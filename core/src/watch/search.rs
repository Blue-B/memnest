//! Read-only transcript search. No database, model, watcher lock or network
//! unless the user explicitly selects the running service with --saved.
use super::{FileState, MAX_JSONL_LINE_BYTES, default_roots, parse_value, read_bounded_line};
use crate::{cli_http, redaction::redact_text, workspace};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDate};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};

#[derive(clap::Args, Debug)]
pub struct Args {
    /// Space-separated keywords, all in one turn. Omit to list transcript sources.
    #[arg(value_name = "WORDS")]
    query: Vec<String>,
    /// Search across workspaces instead of just the current directory.
    #[arg(long, conflicts_with_all = ["paths", "demo"])]
    all: bool,
    /// Only read these JSONL files or directories, regardless of workspace. Repeatable.
    #[arg(long = "path", value_name = "PATH", conflicts_with_all = ["saved", "demo"])]
    paths: Vec<PathBuf>,
    /// Search the local service's saved memories and imported history by meaning.
    #[arg(long, requires = "query", conflicts_with = "demo")]
    saved: bool,
    /// Try built-in sample conversations only. Never reads personal transcripts.
    #[arg(long)]
    demo: bool,
    /// Maximum results, newest files first for transcript search.
    #[arg(short = 'n', long, default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=50))]
    limit: u8,
    /// Print machine-readable output, including file and line or memory ID.
    #[arg(long)]
    json: bool,
}

const DEMO: &[(&str, &str)] = &[
    (
        "checkout.jsonl",
        r#"{"type":"user","sessionId":"checkout","cwd":"/demo/shop","message":{"role":"user","content":"결제 웹훅을 재시도했더니 두 번 청구됐어. 재시도 횟수만 늘리진 마."}}
{"type":"assistant","sessionId":"checkout","cwd":"/demo/shop","message":{"role":"assistant","content":"중복 결제를 막기 위해 event_id를 멱등성 키로 사용했습니다."}}
"#,
    ),
    (
        "retry.jsonl",
        r#"{"type":"session_meta","payload":{"id":"retry","cwd":"/demo/shop"}}
{"type":"event_msg","payload":{"type":"user_message","message":"같은 event_id가 다시 오면 결제는 한 번만 처리해."}}
{"type":"event_msg","payload":{"type":"agent_message","message":"Replay test passed: two webhook deliveries, one charge."}}
"#,
    ),
    (
        "deploy.jsonl",
        r#"{"type":"session","id":"deploy","cwd":"/demo/shop"}
{"type":"message","message":{"role":"user","content":"금요일에는 배포하지 마. 주말에 장애가 나도 대응할 사람이 없어."}}
{"type":"message","message":{"role":"assistant","content":"배포 일정에서 금요일을 제외했습니다."}}
"#,
    ),
];

#[derive(Debug, Serialize)]
struct Hit {
    agent: &'static str,
    date: Option<NaiveDate>,
    role: &'static str,
    #[serde(skip)]
    digest: [u8; 32],
    project: String,
    file: String,
    line: usize,
    text: String,
}

impl Hit {
    fn same_turn(&self, other: &Self) -> bool {
        self.role == other.role && self.digest == other.digest
    }
}

fn clean(text: &str) -> String {
    static CONTROLS: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\u{034f}]").unwrap());
    CONTROLS.replace_all(text, " ").into_owned()
}

fn date(timestamp: &Value) -> Option<NaiveDate> {
    Some(
        DateTime::parse_from_rfc3339(timestamp.as_str()?)
            .ok()?
            .date_naive(),
    )
}

fn origin(agent: &str, date: Option<NaiveDate>) -> String {
    let name = match agent {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "" => "unknown tool",
        other => other,
    };
    let date = date.map_or_else(|| "unknown date".into(), |d| d.to_string());
    format!("{name} · {date}")
}

// Slice around the first match, not the beginning of a long pasted log.
fn snippet(text: &str, at: usize) -> String {
    let start = text[..at]
        .char_indices()
        .rev()
        .nth(54)
        .map_or(0, |(i, _)| i);
    let end = text[start..]
        .char_indices()
        .nth(220)
        .map_or(text.len(), |(i, _)| i + start);
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        clean(&text[start..end]),
        if end < text.len() { "…" } else { "" }
    )
}

fn scan(
    mut reader: impl BufRead,
    path: &Path,
    scope: Option<&str>,
    terms: &[Regex],
    limit: usize,
) -> io::Result<Vec<Hit>> {
    let mut state = FileState::for_path(path);
    let mut buf = Vec::new();
    let mut hits = VecDeque::new();
    let raw_filter = !terms[0].as_str().contains(['\\', '"', '/']);
    for line in 1.. {
        let record = read_bounded_line(&mut reader, &mut buf, MAX_JSONL_LINE_BYTES)?;
        if !record.complete {
            break;
        }
        if record.oversized {
            continue;
        }
        let Ok(raw) = std::str::from_utf8(&buf) else {
            continue;
        };
        // Keep headers for workspace and sidechain metadata. Escaped JSON text
        // must be decoded before ruling out a match (e.g. Unicode escapes).
        if raw_filter
            && !terms[0].is_match(raw)
            && !raw.contains("\\u")
            && !raw.contains("\"session\"")
            && !raw.contains("\"session_meta\"")
        {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let Some(event) = parse_value(&value, &mut state) else {
            continue;
        };
        if let Some(id) = scope {
            let workspace = event
                .cwd
                .as_deref()
                .and_then(|p| workspace::identity(p).ok());
            if workspace.is_none_or(|w| w.id != id) {
                continue;
            }
        }
        if !terms.iter().all(|term| term.is_match(&event.text)) {
            continue;
        }
        let text = redact_text(&event.text);
        let Some(first) = terms[0].find(&text) else {
            continue;
        };
        if !terms[1..].iter().all(|term| term.is_match(&text)) {
            continue;
        }
        let mut date = date(&value["timestamp"]);
        if date.is_none() && event.host == "pi" {
            date = value["message"]["timestamp"]
                .as_i64()
                .and_then(DateTime::from_timestamp_millis)
                .map(|d| d.date_naive());
        }
        let hit = Hit {
            agent: event.host,
            date,
            role: event.role,
            // Compare entire redacted turns without retaining their potentially large bodies.
            digest: Sha256::digest(&text).into(),
            project: clean(&redact_text(&event.project())),
            file: clean(&redact_text(&path.to_string_lossy())),
            line,
            text: snippet(&text, first.start()),
        };
        hits.retain(|old| !hit.same_turn(old));
        if hits.len() == limit {
            hits.pop_front();
        }
        hits.push_back(hit);
    }
    Ok(hits.into_iter().rev().collect())
}

fn merge(hits: &mut Vec<Hit>, found: Vec<Hit>, limit: usize) {
    for hit in found {
        if !hits.iter().any(|old| old.same_turn(&hit)) {
            hits.push(hit);
            if hits.len() == limit {
                break;
            }
        }
    }
}

fn files(paths: &[PathBuf], skipped: &mut usize) -> Result<Vec<PathBuf>> {
    let roots = if paths.is_empty() {
        default_roots()
    } else {
        paths.to_vec()
    };
    let mut files = Vec::new();
    for mut root in roots {
        if paths.is_empty() && matches!(root.try_exists(), Ok(false)) {
            continue;
        }
        // WalkDir follows root directories, but still reports a linked file as a symlink.
        if root.is_symlink() {
            let Ok(target) = root.canonicalize() else {
                *skipped += 1;
                continue;
            };
            root = target;
        }
        for entry in walkdir::WalkDir::new(&root).follow_root_links(false) {
            let Ok(entry) = entry else {
                *skipped += 1;
                continue;
            };
            if entry.file_type().is_file() {
                if entry.path().extension().is_some_and(|e| e == "jsonl") {
                    files.push(entry.into_path());
                } else {
                    ensure!(
                        entry.depth() != 0,
                        "--path expects a .jsonl file or a directory"
                    );
                }
            }
        }
    }
    files.sort();
    files.dedup();
    files.sort_by_cached_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
    Ok(files)
}

async fn scan_files(
    paths: Vec<PathBuf>,
    scope: Option<&str>,
    terms: &[Regex],
    limit: usize,
    skipped: &mut usize,
) -> Result<Vec<Hit>> {
    // Limit concurrent line buffers and consume jobs in file order, not completion order.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let mut jobs = paths.into_iter().map(|path| {
        let terms = terms.to_vec();
        let scope = scope.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let reader = BufReader::with_capacity(64 * 1024, std::fs::File::open(&path)?);
            scan(reader, &path, scope.as_deref(), &terms, limit)
        })
    });
    let mut pending: VecDeque<_> = jobs.by_ref().take(workers).collect();
    let mut hits = Vec::new();
    while let Some(job) = pending.pop_front() {
        match job.await? {
            Ok(found) => merge(&mut hits, found, limit),
            Err(_) => *skipped += 1,
        }
        if hits.len() == limit {
            break;
        }
        if let Some(next) = jobs.next() {
            pending.push_back(next);
        }
    }
    Ok(hits)
}

fn sources(files: usize, skipped: usize, json: bool) -> String {
    if json {
        json!({"files": files, "mode":"history", "skipped":skipped}).to_string()
    } else {
        format!(
            "Memnest · {files} local transcript files found across workspaces\n  memnest search event_id         Search this workspace\n  memnest search --all event_id   Search all workspaces\n  memnest search --demo           Try sample conversations"
        )
    }
}

fn format_hit(title: &str, body: &str, source: &str) -> String {
    let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let (accent, muted, reset) = if color {
        ("\x1b[1;36m", "\x1b[90m", "\x1b[0m")
    } else {
        ("", "", "")
    };
    format!("\n\n  {accent}{title}{reset}\n  {body}\n  {muted}{source}{reset}")
}

fn sanitize_saved(value: &mut Value) {
    match value {
        Value::String(s) => *s = clean(&redact_text(s)),
        Value::Array(items) => items.iter_mut().for_each(sanitize_saved),
        Value::Object(fields) => {
            for (key, mut item) in std::mem::take(fields) {
                sanitize_saved(&mut item);
                fields.insert(clean(&key), item);
            }
        }
        _ => {}
    }
}

fn dedup_saved(reply: &mut Value) -> Result<()> {
    let hits = reply
        .get_mut("results")
        .and_then(Value::as_array_mut)
        .context("missing search results")?;
    let mut seen: Vec<(Option<String>, String)> = Vec::new();
    hits.retain(|hit| {
        let Some(doc) = hit["document"].as_str() else {
            return true;
        };
        // A shared excerpt doesn't prove that two long documents are identical.
        if hit["doc_len"]
            .as_u64()
            .is_some_and(|n| n > doc.chars().count() as u64)
        {
            return true;
        }
        // Imported transcripts carry these labels from Event::documents. A
        // plain saved copy can overlap either role, but never merge both roles.
        let (role, body) = if let Some(body) = doc.strip_prefix("User said: ") {
            (Some("user"), body)
        } else if let Some(body) = doc.strip_prefix("Assistant answered: ") {
            (Some("assistant"), body)
        } else {
            (hit["role"].as_str(), doc)
        };
        if let Some((known, _)) = seen.iter_mut().find(|(known, text)| {
            text == body && (known.is_none() || role.is_none() || known.as_deref() == role)
        }) {
            if known.is_none() {
                *known = role.map(str::to_owned);
            }
            return false;
        }
        seen.push((role.map(str::to_owned), body.to_owned()));
        true
    });
    reply["total"] = json!(hits.len());
    Ok(())
}

async fn saved(args: &Args, query: &str) -> Result<String> {
    let (client, base) = cli_http::service(None)?;
    let mut body = json!({"query":query, "n_results":args.limit});
    if args.all {
        body["project"] = json!("all");
    } else {
        body["cwd"] = json!(std::env::current_dir()?);
    }
    let reply = cli_http::request(&client, base.join("search")?, Some(body))
        .await
        .context(
            "check the local service with `memnest status`, or omit --saved for offline search",
        )?;
    format_saved(reply, args.json)
}

fn format_saved(mut reply: Value, json: bool) -> Result<String> {
    dedup_saved(&mut reply)?;
    sanitize_saved(&mut reply);
    if json {
        return Ok(reply.to_string());
    }
    let hits = reply["results"]
        .as_array()
        .context("missing search results")?;
    let label = if hits.len() == 1 { "result" } else { "results" };
    let mut out = format!("Memnest · saved memory · {} {label}", hits.len());
    for hit in hits {
        let field = |key: &str| hit[key].as_str().unwrap_or_default();
        let source = origin(field("adapter"), date(&hit["timestamp"]));
        out.push_str(&format_hit(
            &format!("{source} · {} · {}", field("chunk_type"), field("project")),
            field("document"),
            field("id"),
        ));
    }
    Ok(out)
}

pub async fn run(args: &Args) -> Result<()> {
    let mut skipped = 0;
    let output = search(args, &mut skipped).await?;
    if let Err(err) = writeln!(io::stdout().lock(), "{output}")
        && err.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(err.into());
    }
    if skipped > 0 {
        writeln!(
            io::stderr().lock(),
            "Warning: could not read {skipped} transcript files or directories."
        )?;
    }
    Ok(())
}

async fn search(args: &Args, skipped: &mut usize) -> Result<String> {
    let mut query = args.query.join(" ");
    if args.demo && args.query.is_empty() {
        query = "event_id".into();
    }
    if !args.demo && args.query.is_empty() {
        let count = files(&args.paths, skipped)?.len();
        return Ok(sources(count, *skipped, args.json));
    }
    ensure!(
        !query.trim().is_empty() && query.chars().count() <= 2000,
        "enter 1 to 2000 characters"
    );
    if args.saved {
        return saved(args, &query).await;
    }
    ensure!(
        query.split_whitespace().count() <= 32,
        "use up to 32 keywords"
    );
    let terms = query
        .split_whitespace()
        .map(|t| Regex::new(&format!("(?i){}", regex::escape(t))))
        .collect::<Result<Vec<_>, _>>()?;
    let limit = usize::from(args.limit);
    let scope = if args.demo || args.all || !args.paths.is_empty() {
        None
    } else {
        Some(
            workspace::identity(
                std::env::current_dir()?
                    .to_str()
                    .context("workspace must be UTF-8")?,
            )?
            .id,
        )
    };
    let hits = if args.demo {
        let mut hits = Vec::new();
        for (name, data) in DEMO {
            let found = scan(data.as_bytes(), Path::new(name), None, &terms, limit)?;
            merge(&mut hits, found, limit);
            if hits.len() == limit {
                break;
            }
        }
        hits
    } else {
        let paths = files(&args.paths, skipped)?;
        scan_files(paths, scope.as_deref(), &terms, limit, skipped).await?
    };
    let mode = if args.demo { "demo" } else { "history" };
    if args.json {
        return Ok(json!({"mode":mode, "results":hits, "skipped":skipped}).to_string());
    }
    let label = if hits.len() == 1 { "result" } else { "results" };
    let mut out = format!("Memnest · {mode} · {} {label} · offline", hits.len());
    for hit in &hits {
        out.push_str(&format_hit(
            &format!(
                "{} · {} · {}",
                origin(hit.agent, hit.date),
                hit.project,
                hit.role
            ),
            &hit.text,
            &format!("{}:{}", hit.file, hit.line),
        ));
    }
    if hits.is_empty() {
        if scope.is_some() {
            out.push_str("\nNo match in this workspace. Try --all to include other projects.");
        } else {
            out.push_str("\nNo matching turn. Try fewer keywords.");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_matching_visible_turns_in_the_selected_workspace() -> Result<()> {
        let input = r#"{"type":"session","cwd":"/work/shop","id":"s1"}
{"type":"message","message":{"role":"user","content":"금요일에는 배포하지 마. password=example98765\u001b[31m"}}
{"type":"message","message":{"role":"assistant","content":"<system-reminder>금요일</system-reminder>ok"}}
{"type":"message","message":{"role":"toolResult","content":"금요일"}}
{"type":"session","cwd":"/other/shop","id":"s2"}
{"type":"message","message":{"role":"user","content":"금요일"}}
{"type":"session","cwd":"/work/shop","id":"s3","parentSession":"s1"}
{"type":"message","message":{"role":"user","content":"금요일"}}
"#;
        let terms = [Regex::new("금요일")?];
        let scope = workspace::identity("/work/shop")?;
        let hits = scan(
            input.as_bytes(),
            Path::new("test.jsonl"),
            Some(&scope.id),
            &terms,
            5,
        )?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 2);
        assert!(!hits[0].text.contains("example98765"));
        assert!(!hits[0].text.contains('\x1b'));
        assert_eq!(
            scan(input.as_bytes(), Path::new("test.jsonl"), None, &terms, 5)?.len(),
            2
        );
        Ok(())
    }

    #[test]
    fn forks_are_searched_but_subagent_runs_are_not() -> Result<()> {
        // pi-subagents workers may lack a parent in the header; only the path tells.
        let worker = r#"{"type":"session","cwd":"/work/shop","id":"w1"}
{"type":"message","message":{"role":"user","content":"needle"}}
"#;
        let fork = r#"{"type":"session","cwd":"/work/shop","id":"f1","timestamp":"2026-01-02T00:00:00Z","parentSession":"/s/parent.jsonl"}
{"type":"message","timestamp":"2026-01-02T00:01:00Z","message":{"role":"user","content":"needle"}}
"#;
        let find = |input: &str, path: &str| {
            scan(
                input.as_bytes(),
                Path::new(path),
                None,
                &[Regex::new("needle").unwrap()],
                5,
            )
            .map(|hits| hits.len())
        };
        let run = "/s/parent/6f9619ff-8b86-4d01-b42d-00cf4fc964ff/run-0/session.jsonl";
        assert_eq!(find(worker, run)?, 0);
        assert_eq!(find(worker, "/s/parent.jsonl")?, 1);
        assert_eq!(find(fork, "/s/fork.jsonl")?, 1);
        Ok(())
    }

    #[test]
    fn newest_distinct_turns_use_the_full_text_and_role() -> Result<()> {
        let shared = "echo".repeat(80);
        let mut input = String::new();
        for (role, suffix) in [
            ("user", "a"),
            ("assistant", "a"),
            ("user", "b"),
            ("user", "b"),
        ] {
            let line = json!({"type":role, "message":{"content":format!("{shared}{suffix}")}});
            input.push_str(&format!("{line}\n"));
        }
        let hits = scan(
            input.as_bytes(),
            Path::new("test.jsonl"),
            None,
            &[Regex::new("echo")?],
            3,
        )?;
        assert_eq!(hits.iter().map(|h| h.line).collect::<Vec<_>>(), [4, 2, 1]);
        Ok(())
    }

    #[tokio::test]
    async fn parallel_files_keep_order_fill_after_duplicates_and_skip_disappearing_files()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let newest = dir.path().join("pi.jsonl");
        let older = dir.path().join("claude.jsonl");
        std::fs::write(
            &newest,
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"echo\"}}\n",
        )?;
        std::fs::write(
            &older,
            r#"{"type":"user","message":{"content":"echo older"}}
{"type":"user","message":{"content":"echo"}}
"#,
        )?;
        let paths = vec![newest, dir.path().join("deleted.jsonl"), older];
        let mut skipped = 0;
        let hits = scan_files(paths, None, &[Regex::new("echo")?], 2, &mut skipped).await?;
        assert_eq!(skipped, 1);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].agent, "pi");
        assert_eq!(hits[1].text, "echo older");
        Ok(())
    }

    #[test]
    fn dates_come_from_turns_not_filenames() -> Result<()> {
        let input = r#"{"type":"message","timestamp":"2025-02-03T01:00:00+09:00","message":{"role":"user","content":"echo pi"}}
{"type":"user","timestamp":"2025-02-04T12:00:00Z","message":{"content":"echo claude"}}
{"type":"event_msg","timestamp":"2025-02-05T03:04:05.678Z","payload":{"type":"user_message","message":"echo codex"}}
{"type":"message","message":{"role":"user","content":"echo millis","timestamp":1735689600000}}
{"type":"user","message":{"content":"echo unknown"}}
"#;
        let hits = scan(
            input.as_bytes(),
            Path::new("2025-03-01.jsonl"),
            None,
            &[Regex::new("echo")?],
            5,
        )?;
        let rows = json!(hits);
        assert_eq!(rows[4]["date"], "2025-02-03");
        assert_eq!(rows[3]["date"], "2025-02-04");
        assert_eq!(rows[2]["date"], "2025-02-05");
        assert_eq!(rows[1]["date"], "2025-01-01");
        assert!(rows[0]["date"].is_null());
        Ok(())
    }

    #[test]
    fn strips_terminal_and_format_controls() {
        let controls = "\x1b\u{85}\u{061c}\u{200b}\u{200c}\u{200d}\u{200e}\u{200f}\u{202e}\u{2060}\u{2067}\u{feff}";
        assert!(clean(controls).trim().is_empty());
        assert_eq!(clean("hello 안녕"), "hello 안녕");
    }

    #[test]
    fn saved_copies_keep_rank_roles_and_distinct_clipped_documents() -> Result<()> {
        let mut reply = json!({"total": 6, "results":[
            {"id":"saved", "document":"sample"},
            {"id":"pi", "document":"User said: sample"},
            {"id":"claude", "document":"User said: sample"},
            {"id":"reply", "document":"Assistant answered: sample"},
            {"id":"long1", "document":"sample", "doc_len":700},
            {"id":"long2", "document":"sample", "doc_len":700}
        ]});
        dedup_saved(&mut reply)?;
        assert_eq!(reply["total"], 4);
        let ids: Vec<_> = reply["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| &hit["id"])
            .collect();
        assert_eq!(ids, ["saved", "reply", "long1", "long2"]);
        assert!(dedup_saved(&mut json!([])).is_err());
        Ok(())
    }

    #[test]
    fn saved_json_and_text_are_safe_and_use_reported_provenance() -> Result<()> {
        let reply = json!({"scope_hint":"a\u{061c}b", "results":[{
            "adapter":"claude-code", "timestamp":"2025-02-07T12:34:56Z",
            "id":"id\u{200f}", "document":"abc\u{200b}비밀번호: fruit123",
            "approach":{"evidence":"\u{001b}abc"}
        }]});
        let out = format_saved(reply.clone(), false)?;
        assert!(out.contains("Claude Code · 2025-02-07"));
        assert!(!out.contains("fruit123"));
        let json = format_saved(reply, true)?;
        let output: Value = serde_json::from_str(&json)?;
        assert!(!json.contains(['\u{061c}', '\u{200f}', '\u{200b}']));
        assert_eq!(output["results"][0]["approach"]["evidence"], " abc");
        assert!(!json.contains("fruit123"));
        assert_eq!(origin("", None), "unknown tool · unknown date");
        Ok(())
    }

    #[test]
    fn missing_roots_do_not_cancel_valid_files_and_wrong_extensions_are_explained() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let valid = dir.path().join("example.jsonl");
        let wrong = dir.path().join("example.txt");
        std::fs::write(&valid, "")?;
        std::fs::write(&wrong, "")?;
        let mut skipped = 0;
        let paths = files(&[dir.path().join("gone"), dir.path().into()], &mut skipped)?;
        assert_eq!(paths, [valid]);
        assert_eq!(skipped, 1);
        assert!(
            files(&[wrong], &mut skipped)
                .unwrap_err()
                .to_string()
                .contains(".jsonl")
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn only_root_links_are_followed() -> Result<()> {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder)?;
        let file = folder.join("file.jsonl");
        std::fs::write(&file, "")?;
        let linked_dir = dir.path().join("root");
        let linked_file = dir.path().join("file-link");
        symlink(&folder, &linked_dir)?;
        symlink(&file, &linked_file)?;
        symlink(&file, folder.join("inner.jsonl"))?;
        symlink(dir.path(), folder.join("loop"))?;
        for root in [linked_dir, linked_file] {
            let mut skipped = 0;
            assert_eq!(files(&[root], &mut skipped)?, [file.canonicalize()?]);
            assert_eq!(skipped, 0);
        }
        Ok(())
    }

    #[test]
    fn escaped_unicode_and_incomplete_last_record() -> Result<()> {
        let data = "{\"type\":\"user\",\"message\":{\"content\":\"\\uae08\\uc694\\uc77c\"}}\n";
        let input = format!("{}{}", data, data.trim_end());
        let hits = scan(
            input.as_bytes(),
            Path::new("history.jsonl"),
            None,
            &[Regex::new("금요일")?],
            1,
        )?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 1);
        Ok(())
    }
}
