//! `memnest hook`: task cards for any host with a prompt hook.
//!
//! MCP defines tool calls the model chooses to make, not hooks into a host's
//! session events, so task cards have to ride on whatever prompt hook the host
//! offers. Those hooks all agree on one thing: run a command, feed it the event
//! on stdin, read stdout. This subcommand is that command, so a host needs one
//! line of configuration instead of a bespoke extension:
//!
//! ```text
//! "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "memnest hook" }] }]
//! "SessionStart":     [{ "hooks": [{ "type": "command", "command": "memnest hook" }] }]
//! ```
//!
//! It reads the payload, asks a running memnest service for task cards, and
//! answers in the shape the host expects. Claude Code and
//! Codex share that shape. With a session id, the prompt is also recorded
//! verbatim into the session's open task card. It never opens the data directory or
//! loads the embedder, and it never fails loudly: a hook that errors out would
//! block the user's prompt, so every failure path prints nothing and exits 0.

use anyhow::{Result, anyhow};
use clap::ValueEnum;
use serde_json::{Value, json};
use std::time::Duration;

/// Keys that mark a payload as a Claude Code or Codex hook event rather than some
/// other host's JSON. `prompt` alone is too common to identify anything.
const CLAUDE_CODE_MARKERS: &[&str] = &["hook_event_name", "session_id", "transcript_path"];

/// Where to look for the user's prompt, most specific first.
const PROMPT_KEYS: &[&str] = &["prompt", "query", "text", "message", "input"];

/// Reply shape. Hosts disagree on whether stdout is parsed or pasted verbatim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum HookFormat {
    /// Pick the shape from the payload: Claude Code's envelope when the payload
    /// looks like one of its hook events, plain text otherwise.
    Auto,
    /// `{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"..."}}`.
    /// The nesting is required; Claude Code ignores a top-level `additionalContext`.
    /// Codex reads the same shape.
    ClaudeCode,
    /// The context on its own, for hosts that append stdout to the prompt.
    Text,
    /// `{"context":"..."}` for hosts that parse stdout but define no envelope.
    Json,
}

/// A payload boiled down to what the hook actually needs.
#[derive(Debug, PartialEq, Eq)]
pub struct Resolved {
    pub prompt: String,
    /// Host session, event, and SessionStart source; task cards need all three.
    pub session_id: Option<String>,
    pub event: String,
    pub source: String,
    /// Never `Auto`: detection has already run.
    pub format: HookFormat,
}

/// Read the payload. Unknown shapes fall back to plain text rather than
/// failing, because an unrecognised host must never block a prompt.
pub fn resolve(raw: &str, requested: HookFormat) -> Resolved {
    let text = |map: &serde_json::Map<String, Value>, key: &str| {
        map.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let (session_id, event, source) = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => (
            text(&map, "session_id"),
            text(&map, "hook_event_name").unwrap_or_default(),
            text(&map, "source").unwrap_or_default(),
        ),
        _ => (None, String::new(), String::new()),
    };
    let (prompt, detected) = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => {
            let prompt = PROMPT_KEYS
                .iter()
                .find_map(|key| map.get(*key).and_then(Value::as_str))
                .unwrap_or_default()
                .to_string();
            // SessionStart carries no prompt, but its event name is just as clear.
            let claude_code = map.contains_key("hook_event_name")
                || (map.contains_key("prompt")
                    && CLAUDE_CODE_MARKERS.iter().any(|key| map.contains_key(*key)));
            let format = if claude_code {
                HookFormat::ClaudeCode
            } else {
                HookFormat::Text
            };
            (prompt, format)
        }
        _ => (raw.to_string(), HookFormat::Text),
    };

    Resolved {
        prompt: prompt.trim().to_string(),
        session_id,
        event,
        source,
        format: match requested {
            HookFormat::Auto => detected,
            explicit => explicit,
        },
    }
}

/// Wrap the context for the host. Empty context renders as empty output so
/// the host appends nothing at all.
pub fn render(format: HookFormat, event: &str, context: &str) -> String {
    if context.trim().is_empty() {
        return String::new();
    }
    let event = if event == "SessionStart" {
        "SessionStart"
    } else {
        "UserPromptSubmit"
    };
    match format {
        HookFormat::ClaudeCode => json!({
            "hookSpecificOutput": {
                "hookEventName": event,
                "additionalContext": context,
            }
        })
        .to_string(),
        HookFormat::Json => json!({ "context": context }).to_string(),
        // `Auto` cannot reach here: `resolve` has already replaced it.
        HookFormat::Text | HookFormat::Auto => context.to_string(),
    }
}

/// Resolve the service address: flag, then environment, then the documented default.
pub fn resolve_url(flag: Option<&str>) -> String {
    flag.map(str::to_string)
        .or_else(|| std::env::var("MEMNEST_URL").ok())
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:3111".to_string())
}

fn client(timeout_ms: u64) -> Result<reqwest::Client> {
    // Never route the token or prompt through an ambient proxy or a redirect.
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(timeout_ms))
        .build()?)
}

/// Whether a bearer token may travel to `base_url`: loopback, or TLS anywhere else.
/// Plain HTTP to another machine would show the token to the network.
pub fn token_may_be_sent(base_url: &str) -> bool {
    reqwest::Url::parse(base_url.trim()).is_ok_and(|url| {
        url.scheme() == "https"
            || matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    })
}

/// Adds MEMNEST_TOKEN when one is set. Refuses instead of sending it, or the
/// request it protects, in the clear to a non-loopback address.
pub fn authorized(
    request: reqwest::RequestBuilder,
    base_url: &str,
) -> Result<reqwest::RequestBuilder> {
    let Some(token) = crate::server::auth_token() else {
        return Ok(request);
    };
    if !token_may_be_sent(base_url) {
        return Err(anyhow!(
            "MEMNEST_TOKEN is only sent to a loopback or https MEMNEST_URL"
        ));
    }
    Ok(request.bearer_auth(token))
}

/// Task-card context for this event; also records the prompt into an open card.
async fn fetch_cards(base_url: &str, resolved: &Resolved, timeout_ms: u64) -> Result<String> {
    let url = format!("{}/task-card/hook", base_url.trim().trim_end_matches('/'));
    let request = client(timeout_ms)?.post(url).json(&json!({
        "event": resolved.event,
        "session_id": resolved.session_id,
        "prompt": resolved.prompt,
        "source": resolved.source,
    }));
    let response = authorized(request, base_url)?.send().await?;
    if !response.status().is_success() {
        return Err(anyhow!("service returned {}", response.status()));
    }
    let body: Value = response.json().await?;
    Ok(body
        .get("context")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

/// Everything between stdin and stdout, so tests can drive the whole path.
/// Returns the exact bytes to print, empty when the host should get nothing.
pub async fn respond(
    raw: &str,
    base_url: &str,
    requested: HookFormat,
    timeout_ms: u64,
) -> (String, Option<String>) {
    let resolved = resolve(raw, requested);
    let card_event = matches!(resolved.event.as_str(), "SessionStart" | "UserPromptSubmit");
    if !card_event || resolved.session_id.is_none() {
        return (String::new(), None);
    }
    match fetch_cards(base_url, &resolved, timeout_ms).await {
        Ok(context) => (render(resolved.format, &resolved.event, &context), None),
        // A missing service is the normal case on a machine where memnest is
        // not running yet, so it is a note on stderr, never a failed prompt.
        Err(e) => (String::new(), Some(e.to_string())),
    }
}

/// Entry point for the `hook` subcommand.
pub async fn run(url: Option<&str>, format: HookFormat, timeout_ms: u64) {
    let raw = std::io::read_to_string(std::io::stdin()).unwrap_or_default();
    let (out, warning) = respond(&raw, &resolve_url(url), format, timeout_ms).await;
    if let Some(warning) = warning {
        eprintln!("memnest hook: no context injected ({warning})");
    }
    if !out.is_empty() {
        println!("{out}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_goes_only_to_loopback_or_https() {
        for url in [
            "http://127.0.0.1:3111",
            "http://localhost:3111/",
            "http://[::1]:3111",
            "https://memnest.example.com",
        ] {
            assert!(token_may_be_sent(url), "{url}");
        }
        for url in [
            "http://192.168.0.10:3111",
            "http://100.64.0.10:3111",
            "http://memnest.example.com",
            "http://localhost.evil.example:3111",
            "not a url",
        ] {
            assert!(!token_may_be_sent(url), "{url}");
        }
    }

    #[test]
    fn claude_code_payload_is_detected_and_read() {
        let raw = r#"{"session_id":"x","hook_event_name":"UserPromptSubmit","cwd":"/work/deploy","prompt":"what did we decide about the deploy port"}"#;
        let resolved = resolve(raw, HookFormat::Auto);
        assert_eq!(resolved.format, HookFormat::ClaudeCode);
        assert_eq!(resolved.prompt, "what did we decide about the deploy port");
    }

    #[test]
    fn claude_code_output_nests_additional_context() {
        let rendered = render(
            HookFormat::ClaudeCode,
            "UserPromptSubmit",
            "remembered: port 8320",
        );
        let parsed: Value = serde_json::from_str(&rendered).unwrap();
        // Claude Code silently drops a top-level additionalContext, so the
        // nesting is the part worth pinning down.
        assert!(parsed.get("additionalContext").is_none());
        let inner = &parsed["hookSpecificOutput"];
        assert_eq!(inner["hookEventName"], "UserPromptSubmit");
        assert_eq!(inner["additionalContext"], "remembered: port 8320");
    }

    #[test]
    fn session_start_is_answered_in_its_own_envelope() {
        // Codex and Claude Code send the same SessionStart shape, without a prompt.
        let raw = r#"{"session_id":"s1","hook_event_name":"SessionStart","source":"compact","cwd":"/work"}"#;
        let resolved = resolve(raw, HookFormat::Auto);
        assert_eq!(resolved.format, HookFormat::ClaudeCode);
        assert_eq!(resolved.session_id.as_deref(), Some("s1"));
        assert_eq!(
            (resolved.event.as_str(), resolved.source.as_str()),
            ("SessionStart", "compact")
        );
        let parsed: Value =
            serde_json::from_str(&render(resolved.format, &resolved.event, "card")).unwrap();
        assert_eq!(
            parsed["hookSpecificOutput"]["hookEventName"],
            "SessionStart"
        );
        assert_eq!(parsed["hookSpecificOutput"]["additionalContext"], "card");
    }

    #[test]
    fn unknown_json_falls_back_to_text_and_scans_prompt_keys() {
        let resolved = resolve(
            r#"{"query":"how do we handle migrations"}"#,
            HookFormat::Auto,
        );
        assert_eq!(resolved.format, HookFormat::Text);
        assert_eq!(resolved.prompt, "how do we handle migrations");

        // A bare `prompt` without host markers is still not Claude Code.
        let bare = resolve(
            r#"{"prompt":"how do we handle migrations"}"#,
            HookFormat::Auto,
        );
        assert_eq!(bare.format, HookFormat::Text);

        // Later keys are only used when the earlier ones are absent.
        let message = resolve(
            r#"{"message":"restore from the backup directory"}"#,
            HookFormat::Auto,
        );
        assert_eq!(message.prompt, "restore from the backup directory");
    }

    #[test]
    fn non_json_stdin_is_taken_as_the_prompt() {
        let resolved = resolve("  which port does deploy use  ", HookFormat::Auto);
        assert_eq!(resolved.format, HookFormat::Text);
        assert_eq!(resolved.prompt, "which port does deploy use");
    }

    #[test]
    fn empty_context_renders_nothing() {
        for format in [HookFormat::ClaudeCode, HookFormat::Text, HookFormat::Json] {
            assert_eq!(render(format, "UserPromptSubmit", ""), "");
            assert_eq!(render(format, "UserPromptSubmit", "   \n "), "");
        }
    }

    #[test]
    fn explicit_format_overrides_detection() {
        let raw = r#"{"session_id":"x","hook_event_name":"UserPromptSubmit","prompt":"long enough prompt here"}"#;
        assert_eq!(resolve(raw, HookFormat::Text).format, HookFormat::Text);
        assert_eq!(
            resolve("plain text", HookFormat::ClaudeCode).format,
            HookFormat::ClaudeCode
        );
    }

    #[tokio::test]
    async fn a_missing_service_prints_nothing() {
        // Port 1 is never a memnest service, so this exercises the path that
        // must not block a user's prompt.
        let raw = r#"{"session_id":"x","hook_event_name":"UserPromptSubmit","cwd":"/work/deploy","prompt":"what did we decide about the deploy port"}"#;
        let (out, warning) = respond(raw, "http://127.0.0.1:1", HookFormat::Auto, 500).await;
        assert_eq!(out, "");
        assert!(
            warning.is_some(),
            "the failure should be reported on stderr"
        );
    }

    #[tokio::test]
    async fn a_prompt_without_a_session_never_calls_the_service() {
        // Memory recall was removed, so only task cards remain and they need a
        // session. An unreachable URL proves no request was attempted.
        let raw = r#"{"cwd":"/work/deploy","prompt":"what did we decide about the deploy port"}"#;
        let (out, warning) = respond(raw, "http://127.0.0.1:1", HookFormat::Auto, 500).await;
        assert_eq!(out, "");
        assert!(warning.is_none());
    }
}
