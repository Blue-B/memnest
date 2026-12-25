//! `memnest watch`: automatic conversation logging with no host configuration.
//!
//! MCP carries tool calls, not session events, so automatic logging normally
//! needs a per-host extension. But every host already writes its transcript to
//! a local JSONL file, and that file is the same event stream an extension
//! would subscribe to. Tailing it works for any host that keeps one, including
//! hosts this crate has never heard of, and costs the user zero lines of
//! configuration:
//!
//! ```text
//! memnest watch
//! ```
//!
//! Hosts are recognised by the shape of a line rather than by the directory it
//! sits in, so `--path` can point at a transcript anywhere.
//!
//! Start at the end of existing files unless `backfill` is set. A new session
//! created while watching is read from its first turn.
//!
//! The operating system reports which files change, so an idle watcher does not
//! keep listing folders. Listings remain as a safety net, see `FULL_SCAN`.

pub mod search;

use crate::models::{ChunkType, Importance, Metadata};
use crate::redaction::redact_text;
use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, Metadata as FileMetadata};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Transcript locations checked when no `--path` is given.
const DEFAULT_ROOTS: &[&str] = &[".claude/projects", ".pi/agent/sessions", ".codex/sessions"];

/// Maximum conversation characters in one independently searchable chunk.
const MAX_TEXT_CHARS: usize = 8000;

/// Hard allocation ceiling for one JSONL record. The reader still consumes an
/// oversized record through its newline, but skips parsing it. This safely
/// bounds machinery blobs while allowing conversation turns up to 16 MiB.
const MAX_JSONL_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Bytes read from one file per cycle. A first `backfill` pass over a large
/// transcript is spread across cycles instead of loaded at once.
const MAX_BYTES_PER_CYCLE: u64 = 4 * 1024 * 1024;

/// Every transcript is listed this often even when the operating system reports
/// changes, because some file systems (network drives, WSL's /mnt/c) do not.
const FULL_SCAN: Duration = Duration::from_secs(60);

/// A file that changed this recently is checked on every pass. Windows reports
/// writes late while the writer keeps the file open.
const HOT: Duration = Duration::from_secs(10 * 60);

/// Collects the burst of writes that one answer causes.
const SETTLE: Duration = Duration::from_secs(1);

/// Look ahead from a new Claude prompt, not from the start of the transcript.
const PROMPT_SCAN_LINES: usize = 200;

const STATE_FILE: &str = "watch-state.json";
const STATE_VERSION: u32 = 2;
const ROW_STATE_VERSION: u32 = 3;
const CURSOR_DB: &str = "watch-cursors.db";

/// One conversation turn worth storing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Event {
    /// Host that wrote the line, reported to the service as the adapter.
    host: &'static str,
    /// `user` or `assistant`; other roles never reach here.
    role: &'static str,
    text: String,
    session_id: String,
    cwd: Option<String>,
    /// Stable identity derived from transcript file identity and byte offset.
    event_id: String,
    /// Host-provided id retained as provenance, never used alone for dedup.
    host_event_id: Option<String>,
    said_at: Option<DateTime<Utc>>,
}

impl Event {
    /// Collection name. The engine buckets by cwd basename, and a transcript
    /// without a cwd belongs to the same root bucket as other unattributed logs.
    fn project(&self) -> String {
        match self
            .cwd
            .as_deref()
            .map(Path::new)
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
        {
            Some("_trash" | "_superseded") | None => "root".to_string(),
            Some(name) => name.to_string(),
        }
    }

    /// Byte positions move when pi prunes old images. Include role and text
    /// because a few writers reuse IDs, and never persist the text itself.
    fn turn_key(&self, offset: u64) -> String {
        let mut hash = Sha256::new();
        for part in [self.host, &self.session_id, self.role, &self.text] {
            hash.update(part.as_bytes());
            hash.update([0]);
        }
        match self.host_event_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => hash.update(id.as_bytes()),
            None => hash.update(offset.to_le_bytes()),
        }
        format!("{:x}", hash.finalize())[..32].to_owned()
    }

    fn assign_identity(
        &mut self,
        identity: &str,
        offset: u64,
        state: &FileState,
    ) -> Option<String> {
        let key = self.turn_key(offset);
        self.event_id = format!("file-{identity}:{offset}");
        if offset < state.rewrite_until {
            if state.seen.contains(&key) {
                return None;
            }
            // A new turn may occupy an old, server-deduplicated offset.
            self.event_id.push_str(&format!(":{key}"));
        }
        Some(key)
    }

    /// Render deterministic ordered chunks after credential redaction. No
    /// conversation text is discarded, including turns larger than one chunk.
    fn documents(&self) -> Vec<String> {
        let label = if self.role == "user" {
            "User said"
        } else {
            "Assistant answered"
        };
        let redacted = redact_text(&self.text);
        split_chars(&redacted, MAX_TEXT_CHARS)
            .into_iter()
            .map(|part| format!("{label}: {part}"))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum ClaudeSource {
    Waiting(DateTime<Utc>),
    Replay,
    PiBridge,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Checkpoint {
    modified: Option<DateTime<Utc>>,
    created: Option<DateTime<Utc>>,
    #[cfg(unix)]
    #[serde(default)]
    inode: u64,
    boundary: String,
}

impl Checkpoint {
    fn new(meta: &FileMetadata, boundary: String) -> Self {
        Self {
            modified: meta.modified().ok().map(Into::into),
            created: meta.created().ok().map(Into::into),
            #[cfg(unix)]
            inode: std::os::unix::fs::MetadataExt::ino(meta),
            boundary,
        }
    }

    fn same_file(&self, meta: &FileMetadata) -> bool {
        #[cfg(unix)]
        if self.inode != std::os::unix::fs::MetadataExt::ino(meta) {
            return false;
        }
        self.created == meta.created().ok().map(Into::into)
    }

    fn unchanged(&self, meta: &FileMetadata) -> bool {
        // Coarse filesystem clocks can give two rapid rewrites the same mtime.
        meta.modified().is_ok_and(|mtime| {
            Some(mtime.into()) == self.modified
                && mtime
                    .elapsed()
                    .is_ok_and(|age| age >= Duration::from_secs(2))
                && self.same_file(meta)
        })
    }
}

/// Per-file progress. `session_id` and `cwd` are cached because pi records them
/// once in a header line that a resumed read starts past.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct FileState {
    #[serde(default)]
    offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sidechain: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    header_scanned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forked_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pi_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude_source: Option<ClaudeSource>,
    // Keep a short-lived app's first prompt available if its file disappears.
    // Conversation text never belongs in the persistent watch cursor.
    #[serde(skip)]
    deferred: Option<Box<Pending>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkpoint: Option<Checkpoint>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    seen: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    rewrite_until: u64,
}

impl FileState {
    fn waiting(&self) -> bool {
        matches!(self.claude_source, Some(ClaudeSource::Waiting(since))
            if (0..5).contains(&(Utc::now() - since).num_seconds()))
    }

    fn for_path(path: &Path) -> Self {
        // pi-subagents nests workers under <parent>/<uuid>/run-<n>/, even
        // when the worker header has no parentSession. Forks are siblings.
        let pi_run = path.parent().is_some_and(|dir| {
            dir.file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("run-"))
                .is_some_and(|n| n.parse::<u64>().is_ok())
                && dir
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|s| s.to_str())
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        });
        Self {
            pi_run,
            ..Default::default()
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct WatchState {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    files: BTreeMap<String, FileState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    heartbeat_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_stored_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "is_zero")]
    interval_secs: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// A parsed line and the offset that reading it reaches. `event` is `None` for
/// lines that carry no storable turn; their offset still has to advance.
#[derive(Debug, Clone, PartialEq)]
struct Pending {
    end_offset: u64,
    event: Option<Event>,
    turn_key: Option<String>,
}

impl Pending {
    fn commit(self, state: &mut FileState) {
        if let Some(key) = self.turn_key {
            state.seen.insert(key);
        }
        state.offset = self.end_offset;
    }
}

fn split_chars(text: &str, max_chars: usize) -> Vec<String> {
    if text.is_empty() || max_chars == 0 {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(max_chars)
        .map(|part| part.iter().collect())
        .collect()
}

/// Remove `<system-reminder>` blocks, which are context the harness injects
/// into the transcript rather than anything a human or the model said.
fn strip_reminders(text: &str) -> String {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        match rest[start + OPEN.len()..].find(CLOSE) {
            Some(end) => rest = &rest[start + OPEN.len() + end + CLOSE.len()..],
            // Unterminated block: everything after it is injected text.
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Pull conversation text out of a message body, dropping every part that is
/// machinery: reasoning traces, tool calls, tool output, images. Those are the
/// parts that made the pi extension's AutoLog unreadable.
fn message_text(message: &Value, pi: bool) -> String {
    let content = message.get("content");
    let raw = match content {
        // Some turns store the body as a bare string.
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            // pi-prune-old-images replaces image parts with this exact marker.
            .filter(|text| !pi || *text != "[image removed after compaction]")
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    strip_reminders(&raw).trim().to_string()
}

fn is_storable(text: &str) -> bool {
    !text.trim().is_empty()
}

/// Claude Code: one object per line, `type` carries the role, and `cwd` and
/// `sessionId` repeat on every line.
fn parse_claude_code(line: &Value) -> Option<Event> {
    let role = match line.get("type").and_then(Value::as_str) {
        Some("user") => "user",
        Some("assistant") => "assistant",
        _ => return None,
    };
    // Sidechains are a subagent talking to itself, and meta lines are injected
    // context; neither is part of the conversation the user had.
    if line.get("isSidechain").and_then(Value::as_bool) == Some(true)
        || line.get("isMeta").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let message = line.get("message")?;
    if message
        .get("role")
        .and_then(Value::as_str)
        .is_some_and(|inner| inner != role)
    {
        return None;
    }
    // A `user` line whose parts are all tool_result is tool output wearing the
    // user role; keeping only `text` parts drops it.
    let text = message_text(message, false);
    if !is_storable(&text) {
        return None;
    }
    Some(Event {
        host: "claude-code",
        role,
        text,
        session_id: line
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        cwd: line
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|cwd| !cwd.is_empty()),
        event_id: String::new(),
        host_event_id: line.get("uuid").and_then(Value::as_str).map(str::to_string),
        said_at: timestamp(line),
    })
}

/// The bridge writes old turns with cc-session-io, then resumes via the SDK.
/// `sdk-ts` alone says nothing about which app owns a conversation.
fn claude_source(line: &Value) -> Option<ClaudeSource> {
    match (line["entrypoint"].as_str()?, line["type"].as_str()?) {
        ("cli", "assistant")
            if line["requestId"].as_str()?.starts_with("req_syn_")
                && line["message"]["id"].as_str()?.starts_with("msg_syn_") =>
        {
            Some(ClaudeSource::Replay)
        }
        ("cli", "user") if line["promptId"].is_string() => Some(ClaudeSource::Other),
        ("sdk-ts", "attachment") if line["attachment"]["type"] == "prompt_snapshot" => {
            let pi = line["attachment"]["systemPrompt"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .any(|s| {
                    s.contains("inside pi, a coding agent harness")
                        || (s.contains("<active_agent name=")
                            && s.contains("Intercom orchestration channel:"))
                });
            Some(if pi {
                ClaudeSource::PiBridge
            } else {
                ClaudeSource::Other
            })
        }
        _ => None,
    }
}

/// pi: `type` is always `message` and the role sits inside. `toolResult` is a
/// role of its own, which keeps tool output out without inspecting parts.
fn parse_pi(line: &Value, state: &FileState) -> Option<Event> {
    if state.pi_run
        || state.sidechain
        || line.get("type").and_then(Value::as_str) != Some("message")
    {
        return None;
    }
    // /fork preserves the original timestamps on the copied branch.
    if let Some(start) = state.forked_at
        && timestamp(line).is_some_and(|at| at < start)
    {
        return None;
    }
    let message = line.get("message")?;
    let role = match message.get("role").and_then(Value::as_str) {
        Some("user") => "user",
        Some("assistant") => "assistant",
        _ => return None,
    };
    let text = message_text(message, true);
    if !is_storable(&text) {
        return None;
    }
    Some(Event {
        host: "pi",
        role,
        text,
        session_id: state.session_id.clone().unwrap_or_default(),
        cwd: state.cwd.clone(),
        event_id: String::new(),
        host_event_id: line.get("id").and_then(Value::as_str).map(str::to_string),
        said_at: timestamp(line),
    })
}

/// Codex keeps conversation events under `event_msg`; only the two visible
/// message variants are conversation text. Developer messages, reasoning,
/// images, and tool traffic have different event types and are ignored.
///
/// Since August 2026 Codex writes each message as a completed item instead of a
/// `user_message` or `agent_message` event. A rollout holds one form or the other.
fn parse_codex(line: &Value, state: &FileState) -> Option<Event> {
    if state.sidechain || line.get("type").and_then(Value::as_str) != Some("event_msg") {
        return None;
    }
    let payload = line.get("payload")?;
    let item = payload.get("item");
    let kind = |value: &Value| value.get("type").and_then(Value::as_str).map(str::to_owned);
    let (role, text) = match (kind(payload).as_deref(), item.and_then(kind).as_deref()) {
        (Some("user_message"), _) => ("user", payload.get("message")?.as_str()?.to_owned()),
        (Some("agent_message"), _) => ("assistant", payload.get("message")?.as_str()?.to_owned()),
        (Some("item_completed"), Some(message @ ("UserMessage" | "AgentMessage"))) => {
            let parts: Vec<&str> = item?
                .get("content")?
                .as_array()?
                .iter()
                .filter_map(|part| part.get("text")?.as_str())
                .collect();
            let role = if message == "UserMessage" {
                "user"
            } else {
                "assistant"
            };
            (role, parts.join("\n"))
        }
        _ => return None,
    };
    let text = strip_reminders(&text).trim().to_string();
    if !is_storable(&text) {
        return None;
    }
    Some(Event {
        host: "codex",
        role,
        text,
        session_id: state.session_id.clone().unwrap_or_default(),
        cwd: state.cwd.clone(),
        event_id: String::new(),
        host_event_id: line
            .get("id")
            .or_else(|| payload.get("id"))
            .or_else(|| item?.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        said_at: timestamp(line),
    })
}

/// Recognise the host from the line itself, so a transcript found anywhere is
/// handled the same way. Header lines update the cached session identity.
fn parse_value(line: &Value, state: &mut FileState) -> Option<Event> {
    if transcript_header(line, state) {
        return None;
    }
    if let Some(event) = parse_claude_code(line) {
        // Claude Code repeats the identity on every line; keep it so the state
        // file stays useful for inspection.
        state.session_id = Some(event.session_id.clone());
        state.cwd = event.cwd.clone();
        state.header_scanned = true;
        return Some(event);
    }
    parse_pi(line, state).or_else(|| parse_codex(line, state))
}

#[cfg(test)]
fn parse_line(raw: &str, state: &mut FileState) -> Option<Event> {
    let line: Value = serde_json::from_str(raw.trim()).ok()?;
    parse_value(&line, state)
}

fn timestamp(line: &Value) -> Option<DateTime<Utc>> {
    line.get("timestamp")?.as_str()?.parse().ok()
}

fn codex_subagent(source: &Value) -> bool {
    let child = |name: &str| {
        name.eq_ignore_ascii_case("subagent")
            || name.eq_ignore_ascii_case("sub_agent")
            || name == "parent_thread_id"
    };
    match source {
        Value::String(kind) => child(kind),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| !value.is_null() && (child(key) || codex_subagent(value))),
        _ => false,
    }
}

/// pi and Codex open transcripts with a line holding session identity.
fn transcript_header(line: &Value, state: &mut FileState) -> bool {
    let header = match line.get("type").and_then(Value::as_str) {
        Some("session") => {
            let parent = line
                .get("parentSession")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            // A fork names a transcript, not a parent id. Never open a path from JSON.
            let fork =
                parent.is_some_and(|s| Path::new(s).extension().is_some_and(|ext| ext == "jsonl"));
            state.forked_at = if fork { timestamp(line) } else { None };
            state.sidechain = state.pi_run
                || (parent.is_some() && !fork)
                || line
                    .get("parentSessionId")
                    .or_else(|| line.get("parent_session_id"))
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty());
            line
        }
        Some("session_meta") => {
            let Some(payload) = line.get("payload") else {
                return false;
            };
            state.sidechain =
                codex_subagent(&payload["source"]) || codex_subagent(&payload["thread_source"]);
            payload
        }
        _ => return false,
    };
    state.session_id = header.get("id").and_then(Value::as_str).map(str::to_string);
    state.cwd = header
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    state.header_scanned = true;
    true
}

/// Existing history is already accounted for, not a backlog. Recover its turn
/// IDs and the last SDK snapshot (possibly after a very long CLI replay) once.
fn scan_prefix(file: &mut File, state: &mut FileState) -> Result<()> {
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut offset = 0;
    let previous = state.session_id.clone();
    while offset < state.offset {
        let line = read_bounded_line(&mut reader, &mut buf, MAX_JSONL_LINE_BYTES)?;
        if !line.complete || offset + line.bytes_read > state.offset {
            break;
        }
        let start = offset;
        offset += line.bytes_read;
        if line.oversized {
            continue;
        }
        let Ok(line) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        if let Some(source) = claude_source(&line) {
            state.claude_source = Some(source);
        }
        let event = parse_value(&line, state);
        if previous.is_some() && state.session_id.is_some() && previous != state.session_id {
            // A different session already occupied this path before upgrade.
            state.offset = 0;
            return Ok(());
        }
        if let Some(event) = event {
            state.seen.insert(event.turn_key(start));
        }
    }
    state.offset = offset;
    state.header_scanned = true;
    Ok(())
}

/// Check both the header and the last committed bytes without re-reading the
/// whole file on every append. A rename can preserve either or both windows.
fn boundary(file: &mut File, offset: u64) -> Result<String> {
    let mut buf = [0u8; 512];
    let n = offset.min(buf.len() as u64) as usize;
    let mut hash = Sha256::new();
    for start in [0, offset - n as u64] {
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf[..n])?;
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize())[..32].to_owned())
}

fn prepare_cursor(
    path: &Path,
    file: &mut File,
    meta: &FileMetadata,
    state: &mut FileState,
) -> Result<()> {
    state.pi_run = FileState::for_path(path).pi_run;
    let Some(mark) = &state.checkpoint else {
        // Excluded pi workers have no visible history to fingerprint.
        if state.offset > 0 && !(state.pi_run && state.offset == meta.len()) {
            scan_prefix(file, state)?;
        }
        return Ok(());
    };
    if meta.len() < state.offset
        || !mark.same_file(meta)
        || (meta.len() == state.offset && mark.modified != meta.modified().ok().map(Into::into))
        || mark.boundary != boundary(file, state.offset)?
    {
        // Forget the old session and parser state, but remember acknowledged
        // and intentionally skipped turns even across a truncate-to-zero.
        *state = FileState {
            rewrite_until: state.rewrite_until.max(state.offset).max(meta.len()),
            seen: std::mem::take(&mut state.seen),
            ..FileState::for_path(path)
        };
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct BoundedLine {
    bytes_read: u64,
    complete: bool,
    oversized: bool,
}

/// Read and consume one complete line while retaining at most `max_bytes`.
/// An incomplete trailing line is consumed only in this temporary reader; its
/// persisted offset remains unchanged so the next pass rereads it from disk.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    buf.clear();
    let mut bytes_read = 0u64;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(BoundedLine {
                bytes_read,
                complete: false,
                oversized: bytes_read > max_bytes as u64,
            });
        }
        let consumed = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        let remaining = max_bytes.saturating_sub(buf.len());
        buf.extend_from_slice(&available[..consumed.min(remaining)]);
        let complete = available[consumed - 1] == b'\n';
        reader.consume(consumed);
        bytes_read += consumed as u64;
        if complete {
            return Ok(BoundedLine {
                bytes_read,
                complete: true,
                oversized: bytes_read > max_bytes as u64,
            });
        }
    }
}

fn final_complete_line_offset(path: &Path) -> Result<u64> {
    const WINDOW: u64 = 8192;
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(0);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8; 1];
    std::io::Read::read_exact(&mut file, &mut last)?;
    if last[0] == b'\n' {
        return Ok(len);
    }

    let mut end = len;
    let mut buf = Vec::new();
    while end > 0 {
        let start = end.saturating_sub(WINDOW);
        buf.resize((end - start) as usize, 0);
        file.seek(SeekFrom::Start(start))?;
        std::io::Read::read_exact(&mut file, &mut buf)?;
        if let Some(index) = buf.iter().rposition(|byte| *byte == b'\n') {
            return Ok(start + index as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

fn file_identity(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(path.to_string_lossy().as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    digest[..32].to_string()
}

/// The first prompt precedes Claude's provenance records. Inspect the bounded
/// opening batch before sending it, not just the prompt's own entrypoint.
fn classify_claude(
    path: &Path,
    offset: u64,
    sdk: bool,
    previous: Option<ClaudeSource>,
) -> Result<ClaudeSource> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut bytes = 0;
    let previous = previous.filter(|source| *source != ClaudeSource::Replay);
    for _ in 0..PROMPT_SCAN_LINES {
        let record = read_bounded_line(&mut reader, &mut buf, MAX_JSONL_LINE_BYTES)?;
        if !record.complete {
            return Ok(previous.unwrap_or_else(|| ClaudeSource::Waiting(Utc::now())));
        }
        if record.oversized {
            break;
        }
        bytes += record.bytes_read;
        if let Ok(line) = serde_json::from_slice::<Value>(&buf)
            && !(sdk && line["entrypoint"] == "cli")
        {
            if let Some(source) = claude_source(&line) {
                // A user-only replay has no synthetic assistant to identify it.
                return Ok(match (sdk, source) {
                    (false, ClaudeSource::PiBridge) => ClaudeSource::Replay,
                    _ => source,
                });
            }
            if line["type"] == "assistant" {
                break;
            }
        }
        if bytes >= MAX_BYTES_PER_CYCLE {
            break;
        }
    }
    Ok(match previous {
        Some(ClaudeSource::PiBridge) => ClaudeSource::PiBridge,
        _ => ClaudeSource::Other,
    })
}

fn parse_pending(
    path: &Path,
    offset: u64,
    line: &Value,
    state: &mut FileState,
) -> Result<Option<Event>> {
    if let Some(entrypoint @ ("cli" | "sdk-ts")) = line["entrypoint"].as_str() {
        let sdk = entrypoint == "sdk-ts";
        if let Some(source) = claude_source(line) {
            state.claude_source = Some(source);
        } else if matches!(state.claude_source, None | Some(ClaudeSource::Waiting(_)))
            || (sdk && state.claude_source == Some(ClaudeSource::Replay))
            || (sdk && line["type"] == "user" && parse_claude_code(line).is_some())
        {
            // A resumed SDK session can belong to a different app.
            state.claude_source = Some(classify_claude(path, offset, sdk, state.claude_source)?);
        }
        if matches!(
            (state.claude_source, sdk),
            (Some(ClaudeSource::Replay), false) | (Some(ClaudeSource::PiBridge), true)
        ) {
            state.header_scanned = true;
            return Ok(None);
        }
    }
    Ok(parse_value(line, state))
}

/// Read whatever has been appended since the last successful send. Only whole
/// lines are returned: a transcript is appended to while we read it, and half a
/// line now would be a lost line later.
fn read_pending(path: &Path, state: &mut FileState, live: bool) -> Result<Vec<Pending>> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    prepare_cursor(path, &mut file, &meta, state)?;
    let mut reader = BufReader::new(&mut file);
    reader.seek(SeekFrom::Start(state.offset))?;

    let mut pending = Vec::new();
    let mut consumed = 0u64;
    let identity = file_identity(path);
    let mut buf = Vec::new();
    loop {
        let start_offset = state.offset + consumed;
        let line = read_bounded_line(&mut reader, &mut buf, MAX_JSONL_LINE_BYTES)?;
        if line.bytes_read == 0 || !line.complete {
            break;
        }
        consumed += line.bytes_read;
        let mut event = if line.oversized {
            tracing::warn!(
                "watch: skipped oversized transcript line in {} at byte {} (limit {} bytes)",
                path.display(),
                start_offset,
                MAX_JSONL_LINE_BYTES
            );
            None
        } else {
            match std::str::from_utf8(&buf) {
                Err(_) => {
                    tracing::warn!(
                        "watch: skipped invalid UTF-8 transcript line in {} at byte {}",
                        path.display(),
                        start_offset
                    );
                    None
                }
                Ok(raw) => match serde_json::from_str::<Value>(raw.trim()) {
                    Ok(value) => parse_pending(path, start_offset, &value, state)?,
                    Err(_) => {
                        tracing::warn!(
                            "watch: skipped malformed JSON transcript line in {} at byte {}",
                            path.display(),
                            start_offset
                        );
                        None
                    }
                },
            }
        };
        let turn_key = event
            .as_mut()
            .and_then(|turn| turn.assign_identity(&identity, start_offset, state));
        if turn_key.is_none() {
            event = None;
        }
        let item = Pending {
            end_offset: state.offset + consumed,
            event,
            turn_key,
        };
        // Commit the replay before the prompt, so a restart probes the same
        // SDK segment and the original five-second deadline still applies.
        if live && state.waiting() {
            state.deferred = Some(Box::new(item));
            break;
        }
        state.deferred = None;
        if matches!(state.claude_source, Some(ClaudeSource::Waiting(_))) {
            state.claude_source = Some(ClaudeSource::Other);
        }
        pending.push(item);
        if consumed >= MAX_BYTES_PER_CYCLE {
            break;
        }
    }
    let end = pending.last().map_or(state.offset, |item| item.end_offset);
    state.checkpoint = Some(Checkpoint::new(&meta, boundary(&mut file, end)?));
    Ok(pending)
}

/// Every `*.jsonl` under the given roots. Missing roots are normal: most
/// machines have only one or two of these hosts installed.
fn discover(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = roots
        .iter()
        .filter(|root| root.exists())
        .flat_map(|root| {
            walkdir::WalkDir::new(root)
                .follow_links(false)
                .into_iter()
                .filter_map(std::result::Result::ok)
                .filter(|entry| entry.file_type().is_file())
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
                .map(|entry| entry.into_path())
        })
        .collect();
    files.sort();
    files.dedup();
    files
}

fn default_roots() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    // Windows gets `C:\Users\me\.claude\projects`, the same spelling an explicit
    // `--path` has; file identities hash the path.
    DEFAULT_ROOTS
        .iter()
        .map(|dir| home.join(dir.replace('/', std::path::MAIN_SEPARATOR_STR)))
        .collect()
}

fn load_state(path: &Path) -> Result<WatchState> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(WatchState {
                version: STATE_VERSION,
                ..Default::default()
            });
        }
        Err(error) => {
            return Err(error).with_context(|| format!("read watch state {}", path.display()));
        }
    };
    let mut state: WatchState = serde_json::from_str(&raw)
        .with_context(|| format!("parse watch state {}", path.display()))?;
    if state.version > ROW_STATE_VERSION {
        return Err(anyhow!(
            "unsupported watch state version {} (maximum {})",
            state.version,
            ROW_STATE_VERSION
        ));
    }
    if state.version < STATE_VERSION {
        // Version 1 stored sidechain as a plain false default, so old entries
        // must rescan their headers to distinguish a main session from a child.
        for file in state.files.values_mut() {
            file.header_scanned = false;
        }
        state.version = STATE_VERSION;
    }
    Ok(state)
}

/// Write through a temporary file so an interrupted save cannot leave a
/// truncated state file, which would replay or skip turns on the next run.
fn save_state(path: &Path, state: &WatchState) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, serde_json::to_vec_pretty(state)?)?;
    std::fs::rename(&temp, path)?;
    Ok(())
}

fn open_existing_cursors(path: &Path, flags: rusqlite::OpenFlags) -> Result<rusqlite::Connection> {
    let cursor_db = path.with_file_name(CURSOR_DB);
    anyhow::ensure!(
        std::fs::symlink_metadata(&cursor_db)?.is_file(),
        "expected regular cursor database"
    );
    Ok(rusqlite::Connection::open_with_flags(cursor_db, flags)?)
}

fn read_rows(db: &rusqlite::Connection, state: &mut WatchState) -> Result<()> {
    let mut stmt = db.prepare("SELECT path,state FROM cursors")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        state.files.insert(
            row.get(0)?,
            serde_json::from_str(&row.get::<_, String>(1)?)?,
        );
    }
    Ok(())
}

// A single portable file in backups; old and new binaries can restore it.
pub fn export_cursors(dir: &Path) -> Result<Vec<u8>> {
    let path = dir.join(STATE_FILE);
    anyhow::ensure!(
        std::fs::symlink_metadata(&path)?.is_file(),
        "expected regular watch state"
    );
    let mut state = load_state(&path)?;
    if state.version == ROW_STATE_VERSION {
        let db = open_existing_cursors(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        read_rows(&db, &mut state)?;
    }
    state.version = STATE_VERSION;
    // A restore gives the file a new time. Sessions after this one are new to it.
    state.heartbeat_at = std::fs::metadata(&path)?.modified().ok().map(Into::into);
    Ok(serde_json::to_vec(&state)?)
}

fn write_rows<'a>(
    db: &mut rusqlite::Connection,
    entries: impl Iterator<Item = (&'a String, &'a FileState)>,
    replacing: bool,
) -> Result<()> {
    let tx = db.transaction()?;
    if replacing {
        tx.execute_batch("CREATE TABLE IF NOT EXISTS cursors(path TEXT PRIMARY KEY, state TEXT NOT NULL) WITHOUT ROWID; DELETE FROM cursors;")?;
    }
    {
        let mut stmt = tx.prepare("INSERT OR REPLACE INTO cursors VALUES (?1,?2)")?;
        for (key, entry) in entries {
            stmt.execute(rusqlite::params![key, serde_json::to_string(entry)?])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn save_header(path: &Path, state: &WatchState) -> Result<()> {
    save_state(
        path,
        &WatchState {
            version: ROW_STATE_VERSION,
            last_stored_at: state.last_stored_at,
            interval_secs: state.interval_secs,
            ..Default::default()
        },
    )
}

fn touch_state(path: &Path) -> Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .set_modified(std::time::SystemTime::now())?;
    Ok(())
}

/// One portable status line for `memnest status`. The state heartbeat works
/// for systemd, launchd, and manually started watchers alike.
pub fn status_message(state_dir: &Path, now: DateTime<Utc>) -> String {
    let path = state_dir.join(STATE_FILE);
    if !path.exists() {
        return "capture: not started (run `memnest watch`)".to_string();
    }
    let state = match load_state(&path) {
        Ok(state) => state,
        Err(error) => return format!("capture: WARNING unreadable state ({error:#})"),
    };
    if state.version == ROW_STATE_VERSION && !state_dir.join(CURSOR_DB).is_file() {
        return "capture: WARNING missing cursor database".to_string();
    }
    let heartbeat = state.heartbeat_at.or_else(|| {
        std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .map(DateTime::<Utc>::from)
    });
    let Some(heartbeat) = heartbeat else {
        return "capture: WARNING no heartbeat (run `memnest watch`)".to_string();
    };
    let grace = i64::try_from(state.interval_secs.saturating_mul(3))
        .unwrap_or(i64::MAX)
        .max(300);
    let active = now.signed_duration_since(heartbeat).num_seconds() <= grace;
    let last_stored = state
        .last_stored_at
        .map(|at| at.to_rfc3339())
        .unwrap_or_else(|| "unknown".to_string());
    format!(
        "capture: {} (heartbeat {}; last stored {}; past-history completeness not checked)",
        if active { "active" } else { "WARNING stale" },
        heartbeat.to_rfc3339(),
        last_stored
    )
}

#[derive(Default)]
struct Sent {
    new_chunks: usize,
    skipped_chunks: usize,
}

async fn post_event(client: &reqwest::Client, base_url: &str, event: &Event) -> Result<Sent> {
    let documents = event.documents();
    let total = documents.len() as i64;
    let mut sent = Sent::default();
    for (index, document) in documents.into_iter().enumerate() {
        let metadata = Metadata {
            chunk_type: ChunkType::AutoLog,
            importance: Importance::Log,
            session_id: event.session_id.clone(),
            cwd: event.cwd.clone(),
            source: Some(format!("{}.transcript", event.host)),
            adapter: Some(event.host.to_string()),
            adapter_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            role: Some(event.role.to_string()),
            event_id: Some(event.event_id.clone()),
            said_at: event.said_at,
            source_ids: event.host_event_id.clone().into_iter().collect(),
            sequence: Some(index as i64 + 1),
            total: Some(total),
            truncated: false,
            ..Default::default()
        };
        let request = client
            .post(format!("{}/add", base_url.trim_end_matches('/')))
            .json(&json!({
                "text": document,
                "project": if event.cwd.is_none() { event.project() } else { Default::default() },
                "cwd": event.cwd,
                "metadata": metadata,
            }));
        let request = crate::hook::authorized(request, base_url)?;

        let response = request.send().await.context("service unreachable")?;
        let http_status = response.status();
        let body: Value = response
            .json()
            .await
            .context("service returned a non-JSON /add response")?;
        let add_status = body.get("status").and_then(Value::as_str).unwrap_or("");
        if !http_status.is_success() || !matches!(add_status, "succeeded" | "deduplicated") {
            return Err(anyhow!(
                "service /add returned HTTP {http_status} status={add_status:?}"
            ));
        }
        if add_status == "succeeded" {
            sent.new_chunks += 1;
        } else {
            // Includes existing, trashed, superseded, and purged event IDs.
            sent.skipped_chunks += 1;
        }
    }
    Ok(sent)
}

/// Send one file's pending turns, advancing the offset only past turns that
/// were actually accepted so a failure costs a retry rather than a memory.
async fn drain_file(
    client: &reqwest::Client,
    base_url: &str,
    path: &Path,
    state: &mut FileState,
    live: bool,
) -> Result<usize> {
    let (pending, vanished) = if let Some(held) = state.deferred.as_deref()
        && !path.try_exists()?
    {
        if state.waiting() {
            return Ok(0);
        }
        (vec![held.clone()], true)
    } else {
        (read_pending(path, state, live)?, false)
    };
    let mut stored = 0;
    for item in pending {
        if let Some(event) = &item.event {
            match post_event(client, base_url, event).await {
                Ok(sent) => stored += sent.new_chunks + sent.skipped_chunks,
                Err(e) => {
                    // The batch boundary is ahead of the last acknowledged line.
                    state.checkpoint = None;
                    return Err(e);
                }
            }
        }
        item.commit(state);
    }
    if vanished {
        state.deferred = None;
        state.claude_source = None;
        state.checkpoint = None;
    }
    Ok(stored)
}

/// Skip historical prefixes, not the first prompt of a new session. On filesystems
/// without birth times the initial sweep is the baseline. Ignore old archives
/// moved into a watched tree with their modification time intact.
fn new_session(path: &Path, started: std::time::SystemTime, initial: bool) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if meta.modified().is_ok_and(|time| time < started) {
        return false;
    }
    meta.created().map_or(!initial, |time| time >= started)
}

fn initial_cursor(
    path: &Path,
    files: &BTreeMap<String, FileState>,
    started: std::time::SystemTime,
    initial: bool,
) -> Result<FileState> {
    // A renamed file goes on where it was read under its old name.
    let meta = path.metadata()?;
    if let Some((_, moved)) = files.iter().find(|(old, file)| {
        file.checkpoint
            .as_ref()
            .is_some_and(|mark| mark.same_file(&meta))
            && !Path::new(old).exists()
    }) {
        return Ok(moved.clone());
    }
    let mut entry = FileState::for_path(path);
    if !new_session(path, started, initial) {
        // A partially written final line must be read when it is completed.
        entry.offset = final_complete_line_offset(path)?;
        return Ok(entry);
    }
    // Ordinary copies get fresh filesystem timestamps. Only skip turns we
    // actually know, not a user's first message based on its wall clock.
    let mut reader = BufReader::new(File::open(path)?);
    let mut buf = Vec::new();
    let first = read_bounded_line(&mut reader, &mut buf, MAX_JSONL_LINE_BYTES)?;
    if first.complete
        && !first.oversized
        && let Ok(header) = serde_json::from_slice(&buf)
        && transcript_header(&header, &mut entry)
        && let Some(id) = entry.session_id.as_deref().filter(|id| !id.is_empty())
        && let Some(original) = files.values().find(|f| f.session_id.as_deref() == Some(id))
    {
        entry.seen.clone_from(&original.seen);
        entry.rewrite_until = reader.get_ref().metadata()?.len();
    }
    Ok(entry)
}

/// One pass over every transcript. Returns the number of turns stored.
async fn sweep(
    client: &reqwest::Client,
    base_url: &str,
    roots: &[PathBuf],
    state: &mut WatchState,
    backfill: bool,
    started: std::time::SystemTime,
    initial: bool,
) -> (usize, Vec<String>) {
    let mut stored = 0;
    let mut changed = Vec::new();
    let mut paths = discover(roots);
    for (key, entry) in &state.files {
        if entry.deferred.is_some() && !entry.waiting() && !Path::new(key).exists() {
            paths.push(PathBuf::from(key));
        }
    }
    for path in paths {
        let key = path.to_string_lossy().to_string();
        let known = state.files.contains_key(&key);
        if !known && !backfill {
            let Ok(entry) = initial_cursor(&path, &state.files, started, initial) else {
                // Retry discovery rather than replay an unreadable historical file.
                continue;
            };
            state.files.insert(key.clone(), entry);
        }
        let entry = state.files.entry(key).or_default();
        if let Some(mark) = &entry.checkpoint
            && std::fs::metadata(&path).is_ok_and(|m| m.len() == entry.offset && mark.unchanged(&m))
        {
            continue;
        }
        let before = entry.clone();
        match drain_file(client, base_url, &path, entry, !backfill).await {
            Ok(count) => stored += count,
            Err(e) => {
                // Almost always the service being down. Keep the offset where
                // it is and try the same turns again next cycle.
                tracing::warn!("watch: paused on {} ({e:#})", path.display());
            }
        }
        if !known || before != *entry {
            changed.push(path.to_string_lossy().into_owned());
        }
    }
    (stored, changed)
}

/// Explicit one-shot history replay. Never reads or writes the live watch cursor.
/// Retry from the start after a failure; the service deduplicates stable event IDs.
pub async fn import_history(url: Option<&str>, paths: &[String], dry_run: bool) -> Result<Value> {
    if paths.is_empty() {
        return Err(anyhow!(
            "history import requires --path to select the source explicitly"
        ));
    }
    let mut files = Vec::new();
    for path in paths {
        if !Path::new(path).is_absolute() {
            return Err(anyhow!(
                "history import requires an absolute --path; use the original capture path"
            ));
        }
        for entry in walkdir::WalkDir::new(path).follow_links(false) {
            let entry = entry.with_context(|| format!("discover history in {path}"))?;
            if entry.file_type().is_file()
                && entry.path().extension().is_some_and(|ext| ext == "jsonl")
            {
                files.push(entry.into_path());
            }
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err(anyhow!(
            "no transcript JSONL files found in the selected paths"
        ));
    }
    // Bound this run to complete lines present before import, even in live files.
    let files = files
        .into_iter()
        .map(|path| {
            let end = final_complete_line_offset(&path)?;
            Ok((path, end))
        })
        .collect::<Result<Vec<_>>>()?;
    let client = if dry_run {
        None
    } else {
        Some(
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(120))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        )
    };
    let base_url = crate::hook::resolve_url(url);
    let mut reports = Vec::new();
    let (mut total_eligible, mut total_new, mut total_skipped) = (0, 0, 0);
    for (path, end) in files {
        let mut state = FileState::default();
        let (mut turns, mut eligible, mut new_chunks, mut skipped_chunks) = (0, 0, 0, 0);
        while state.offset < end {
            if std::fs::metadata(&path)?.len() < end {
                return Err(anyhow!(
                    "history file shrank during import; retry: {}",
                    path.display()
                ));
            }
            let before = state.offset;
            for item in read_pending(&path, &mut state, false)? {
                if item.end_offset > end {
                    break;
                }
                if let Some(event) = item.event {
                    turns += 1;
                    eligible += event.documents().len();
                    if let Some(client) = &client {
                        let sent = post_event(client, &base_url, &event).await
                            .context("history import stopped; earlier chunks may be stored; retrying the same source is safe")?;
                        new_chunks += sent.new_chunks;
                        skipped_chunks += sent.skipped_chunks;
                    }
                }
                state.offset = item.end_offset;
            }
            if state.offset == before {
                return Err(anyhow!(
                    "history file changed during import; retry: {}",
                    path.display()
                ));
            }
        }
        total_eligible += eligible;
        total_new += new_chunks;
        total_skipped += skipped_chunks;
        reports.push(json!({
            "path": path, "scanned_bytes": end, "eligible_turns": turns,
            "eligible_chunks": eligible, "new_chunks": new_chunks,
            "skipped_chunks": skipped_chunks
        }));
    }
    Ok(json!({
        "mode": if dry_run { "preview" } else { "import" },
        "files": reports, "eligible_chunks": total_eligible,
        "new_chunks": total_new, "skipped_chunks": total_skipped,
        "note": "eligible is not missing; skipped includes existing and deleted memories; live watch cursors are unchanged"
    }))
}

/// What the operating system reported since the last pass.
#[derive(Debug, Default, PartialEq, Eq)]
struct Reported {
    /// Transcripts that changed and folders that appeared.
    paths: BTreeSet<PathBuf>,
    /// Reports were lost, so every folder has to be listed.
    lost: bool,
}

impl Reported {
    fn note(&mut self, event: notify::Result<notify::Event>) {
        let Ok(event) = event else {
            self.lost = true;
            return;
        };
        self.lost |= event.need_rescan();
        if event.kind.is_access() || event.kind.is_remove() {
            return;
        }
        // Windows also reports a folder as modified whenever a file in it is.
        let appeared = !event.kind.is_modify()
            || matches!(
                event.kind,
                notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
            );
        self.paths.extend(event.paths.into_iter().filter(|path| {
            (path.extension().is_some_and(|ext| ext == "jsonl") || (appeared && path.is_dir()))
                && !path.is_symlink()
        }));
    }
}

/// Reports changes under the roots, so that a pass reads only the files that
/// changed. Reports are hints: `sweep` still decides what is new.
struct Reporter {
    watcher: Option<notify::RecommendedWatcher>,
    /// Roots without a watch: not created yet, or refused by the system.
    missing: Vec<PathBuf>,
    reported: Arc<Mutex<Reported>>,
    wake: Arc<tokio::sync::Notify>,
}

impl Reporter {
    fn new(roots: &[PathBuf]) -> Self {
        let reported = Arc::new(Mutex::new(Reported::default()));
        let wake = Arc::new(tokio::sync::Notify::new());
        let (sink, bell) = (reported.clone(), wake.clone());
        let kinds = notify::EventKindMask::CREATE
            | notify::EventKindMask::MODIFY_DATA
            | notify::EventKindMask::MODIFY_NAME;
        let watcher = <notify::RecommendedWatcher as notify::Watcher>::new(
            move |event| {
                let mut reported = sink.lock().unwrap_or_else(PoisonError::into_inner);
                reported.note(event);
                if *reported != Reported::default() {
                    bell.notify_one();
                }
            },
            notify::Config::default()
                .with_follow_symlinks(false)
                .with_event_kinds(kinds),
        );
        if let Err(error) = &watcher {
            tracing::warn!("watch: no change reports, listing folders instead ({error})");
        }
        let mut reporter = Self {
            watcher: watcher.ok(),
            missing: Vec::new(),
            reported,
            wake,
        };
        reporter.attach(roots);
        reporter
    }

    /// Watch the roots that exist by now, also the ones watched before: a root that
    /// was deleted and made again is another folder, and an earlier walk may have
    /// run into the limit of watches. A listing follows, so nothing gets lost.
    fn attach(&mut self, roots: &[PathBuf]) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        self.missing = roots.to_vec();
        self.missing.retain(|root| {
            if !root.exists() {
                return true;
            }
            match notify::Watcher::watch(watcher, root, notify::RecursiveMode::Recursive) {
                Ok(()) => false,
                Err(error) => {
                    tracing::warn!("watch: no change reports for {} ({error})", root.display());
                    true
                }
            }
        });
    }

    /// A deleted root takes its watch along. Listings are frequent again from the
    /// moment it is back until it is attached.
    fn note_missing(&mut self, roots: &[PathBuf]) {
        for root in roots {
            if !root.exists() && !self.missing.contains(root) {
                self.missing.push(root.clone());
            }
        }
    }

    /// Every existing root reports its changes.
    fn complete(&self) -> bool {
        self.watcher.is_some() && !self.missing.iter().any(|root| root.exists())
    }

    fn take(&self) -> Reported {
        std::mem::take(&mut *self.reported.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn recently_modified(path: &str) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < HOT))
}

/// Entry point for the continuous/incremental `watch` subcommand.
pub async fn run(
    url: Option<&str>,
    paths: &[String],
    state_dir: &Path,
    once: bool,
    interval_secs: u64,
    backfill: bool,
) -> Result<()> {
    let base_url = crate::hook::resolve_url(url);
    let roots: Vec<PathBuf> = if paths.is_empty() {
        default_roots()
    } else {
        paths.iter().map(PathBuf::from).collect()
    };
    if roots.is_empty() {
        return Err(anyhow!(
            "no transcript directory to watch; pass --path <dir>"
        ));
    }

    let _lock = crate::acquire_watch_lock(state_dir)?;
    crate::secure_data_dir(state_dir)?;
    let state_path = state_dir.join(STATE_FILE);
    // Every pass touches the state file. A session that began after the last pass of
    // the previous run is new, not history from before the installation.
    let mut started = std::time::SystemTime::now();
    if let Ok(last_pass) = std::fs::metadata(&state_path).and_then(|meta| meta.modified()) {
        started = started.min(last_pass - FULL_SCAN);
    }
    if !state_path.exists() {
        anyhow::ensure!(
            !state_dir.join(CURSOR_DB).exists(),
            "missing watch header; restore cursor state before starting"
        );
        save_state(
            &state_path,
            &WatchState {
                version: STATE_VERSION,
                ..Default::default()
            },
        )?;
    }
    let mut state = load_state(&state_path)?;
    if let Some(exported) = state.heartbeat_at {
        started = started.min(std::time::SystemTime::from(exported) - FULL_SCAN);
    }
    let migrating = state.version != ROW_STATE_VERSION;
    let mut db = if migrating {
        let path = state_dir.join(CURSOR_DB);
        if path.symlink_metadata().is_ok() {
            anyhow::ensure!(
                path.symlink_metadata()?.is_file(),
                "expected regular cursor database"
            );
        }
        let mut db = rusqlite::Connection::open(path)?;
        write_rows(&mut db, state.files.iter(), true)?;
        db
    } else {
        // Opening read/write without CREATE recovers a hot rollback journal but
        // never silently creates a replacement for missing progress.
        let db = open_existing_cursors(&state_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        read_rows(&db, &mut state)?;
        db
    };

    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(120))
        .build()?;
    let interval_secs = interval_secs.max(1);
    let interval = Duration::from_secs(interval_secs);
    let new_header = migrating || state.interval_secs != interval_secs;
    state.interval_secs = interval_secs;

    tracing::info!(
        "watch: {} -> {base_url} (state {})",
        roots
            .iter()
            .map(|root| root.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
        state_path.display()
    );

    if new_header {
        save_header(&state_path, &state)?;
    } else {
        touch_state(&state_path)?;
    }
    // Attach before the first listing, so nothing can change unnoticed between.
    let mut reporter = (!once).then(|| Reporter::new(&roots));
    let mut hot: BTreeSet<String> = BTreeSet::new();
    // Files that moved on in the last pass: a large one is read in several passes.
    let mut advanced: Vec<String> = Vec::new();
    let mut listed: Option<Instant> = None;
    let mut lost = false;
    let mut worked: Option<Instant> = None;
    loop {
        // The clock was set back. New files would look older than this run.
        let now = std::time::SystemTime::now();
        if now < started {
            started = now - FULL_SCAN;
        }
        let mut reported = reporter.as_ref().map(Reporter::take).unwrap_or_default();
        lost |= reported.lost;
        // Cursors are stored under the name a listing gives. Only Linux is sure
        // to report that same name, so elsewhere a new name means a listing.
        if !cfg!(target_os = "linux") {
            let before = reported.paths.len();
            reported
                .paths
                .retain(|path| state.files.contains_key(&*path.to_string_lossy()));
            lost |= reported.paths.len() < before;
        }
        if let Some(reporter) = &mut reporter {
            reporter.note_missing(&roots);
        }
        let every = if lost || !reporter.as_ref().is_some_and(Reporter::complete) {
            interval
        } else {
            FULL_SCAN.max(interval)
        };
        let full = listed.is_none_or(|at| at.elapsed() >= every);
        let targets: Vec<PathBuf> = if full {
            lost = false;
            if let Some(reporter) = &mut reporter {
                reporter.attach(&roots);
            }
            roots.clone()
        } else {
            hot.retain(|path| recently_modified(path));
            hot.iter()
                .chain(&advanced)
                .map(PathBuf::from)
                .chain(reported.paths)
                .collect()
        };
        let (stored, changed) = sweep(
            &client,
            &base_url,
            &targets,
            &mut state,
            backfill,
            started,
            listed.is_none(),
        )
        .await;
        if full {
            listed = Some(Instant::now());
        }
        if !changed.is_empty() {
            // Stop on failure. Restart from committed positions, never from unsaved memory.
            write_rows(&mut db, changed.iter().map(|k| (k, &state.files[k])), false)?;
            hot.extend(changed.iter().cloned());
            worked = Some(Instant::now());
        }
        advanced = changed;
        if stored > 0 {
            state.last_stored_at = Some(Utc::now());
            save_header(&state_path, &state)?;
            tracing::info!("watch: processed {stored} transcript chunk(s), including duplicates");
        } else {
            touch_state(&state_path)?;
        }
        let Some(reporter) = &reporter else {
            return Ok(());
        };
        tokio::select! {
            // At once after a pause, otherwise at the usual pace.
            () = reporter.wake.notified() => {
                let rest = worked.map_or(SETTLE, |at| interval.saturating_sub(at.elapsed()));
                tokio::time::sleep(rest.max(SETTLE)).await;
            }
            () = tokio::time::sleep(interval) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const BODY: &str = "the deploy port is eight three two zero";

    #[tokio::test]
    async fn reports_changed_transcripts_and_new_folders_only() -> Result<()> {
        async fn next(reporter: &Reporter) -> Reported {
            let _ = tokio::time::timeout(Duration::from_secs(10), reporter.wake.notified()).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            reporter.take()
        }
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?.join("sessions");
        let later = root.with_file_name("later");
        std::fs::create_dir(&root)?;
        let file = root.join("a.jsonl");
        std::fs::write(&file, "one\n")?;

        let mut reporter = Reporter::new(&[root.clone(), later.clone()]);
        assert!(reporter.complete(), "a root that does not exist is normal");
        tokio::time::sleep(Duration::from_millis(300)).await;
        reporter.take();

        std::fs::write(root.join("notes.md"), "not a transcript")?;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)?
            .write_all(b"two\n")?;
        let seen = next(&reporter).await;
        assert_eq!(seen.paths, BTreeSet::from([file]));
        assert!(!seen.lost);

        let project = root.join("project");
        std::fs::create_dir(&project)?;
        assert!(next(&reporter).await.paths.contains(&project));

        std::fs::create_dir(&later)?;
        assert!(!reporter.complete(), "an unwatched root needs listing");
        reporter.attach(&[root.clone(), later.clone()]);
        assert!(reporter.complete());
        std::fs::write(later.join("b.jsonl"), "one\n")?;
        assert!(next(&reporter).await.paths.contains(&later.join("b.jsonl")));
        Ok(())
    }

    fn claude_line(role: &str, text: &str) -> String {
        json!({
            "type": role,
            "uuid": "u-1",
            "sessionId": "s-1",
            "cwd": "/home/dev/acme",
            "isSidechain": false,
            "message": { "role": role, "content": [{ "type": "text", "text": text }] }
        })
        .to_string()
    }

    fn write_lines(path: &Path, lines: &[String]) {
        let mut file = std::fs::File::create(path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn append_lines(path: &Path, lines: &[String]) {
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn drain(path: &Path, state: &mut FileState) -> Vec<Event> {
        let pending = read_pending(path, state, false).unwrap();
        let mut events = Vec::new();
        for mut item in pending {
            if let Some(event) = item.event.take() {
                events.push(event);
            }
            item.commit(state);
        }
        events
    }

    #[test]
    fn claude_code_turns_are_parsed_with_identity() {
        let mut state = FileState::default();
        let event = parse_line(&claude_line("user", BODY), &mut state).unwrap();
        assert_eq!(event.host, "claude-code");
        assert_eq!(event.role, "user");
        assert_eq!(event.text, BODY);
        assert_eq!(event.session_id, "s-1");
        assert_eq!(event.cwd.as_deref(), Some("/home/dev/acme"));
        // The engine buckets by cwd basename, not by the whole path.
        assert_eq!(event.project(), "acme");
        assert!(event.documents()[0].starts_with("User said: "));

        let assistant = parse_line(&claude_line("assistant", BODY), &mut state).unwrap();
        assert_eq!(assistant.role, "assistant");
        assert!(assistant.documents()[0].starts_with("Assistant answered: "));

        let conflicting = json!({
            "type": "user",
            "sessionId": "s-1",
            "cwd": "/home/dev/acme",
            "message": { "role": "assistant", "content": BODY }
        });
        assert!(parse_line(&conflicting.to_string(), &mut state).is_none());
    }

    #[test]
    fn pi_turns_take_identity_from_the_session_header() {
        let mut state = FileState::default();
        let header = json!({"type":"session","id":"pi-9","cwd":"/home/dev/widgets"}).to_string();
        // The header itself stores nothing but teaches the parser who is talking.
        assert!(parse_line(&header, &mut state).is_none());
        assert_eq!(state.session_id.as_deref(), Some("pi-9"));

        let line = json!({
            "type": "message",
            "id": "m-3",
            "message": { "role": "user", "content": [{ "type": "text", "text": BODY }] }
        })
        .to_string();
        let event = parse_line(&line, &mut state).unwrap();
        assert_eq!(event.host, "pi");
        assert_eq!(event.session_id, "pi-9");
        assert_eq!(event.project(), "widgets");
        assert_eq!(event.host_event_id.as_deref(), Some("m-3"));
        assert!(event.event_id.is_empty());

        // A transcript with no cwd anywhere still has to land somewhere.
        let mut bare = FileState::default();
        parse_line(
            &json!({"type":"session","id":"pi-0"}).to_string(),
            &mut bare,
        );
        let orphan = parse_line(&line, &mut bare).unwrap();
        assert_eq!(orphan.project(), "root");

        for reserved in ["_trash", "_superseded"] {
            bare.cwd = Some(format!("/tmp/{reserved}"));
            assert_eq!(parse_line(&line, &mut bare).unwrap().project(), "root");
        }

        let mut child = FileState::default();
        parse_line(
            &json!({"type":"session","id":"child","cwd":"/tmp/x","parentSession":"parent"})
                .to_string(),
            &mut child,
        );
        assert!(child.sidechain);
        assert!(parse_line(&line, &mut child).is_none());
    }

    #[test]
    fn pi_forks_keep_new_turns_but_not_the_copied_branch_or_child_runs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("fork.jsonl");
        let header = json!({
            "type":"session", "id":"branch", "cwd":"/project",
            "timestamp":"2026-01-02T00:00:00Z", "parentSession":dir.path().join("parent.jsonl")
        });
        let turn = |day: u8| {
            json!({"type":"message", "id":format!("m{day}"),
            "timestamp":format!("2026-01-0{day}T00:00:00Z"),
            "message":{"role":"user","content":"run the checks again"}})
            .to_string()
        };
        write_lines(&path, &[header.to_string(), turn(1), turn(2)]);
        let mut state = FileState::default();
        let events = drain(&path, &mut state);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].session_id, "branch");
        assert_eq!(events[0].host_event_id.as_deref(), Some("m2"));

        // A 0.7.0 cursor already past the header must recover on the next append.
        let mut old = FileState {
            offset: state.offset,
            sidechain: true,
            header_scanned: true,
            ..Default::default()
        };
        append_lines(&path, &[turn(3)]);
        assert_eq!(drain(&path, &mut old).len(), 1);
        assert!(!old.sidechain);

        let run = dir
            .path()
            .join("parent")
            .join(uuid::Uuid::new_v4().to_string())
            .join("run-1");
        std::fs::create_dir_all(&run)?;
        let child = run.join("worker.jsonl");
        for header in [
            header,
            json!({"type":"session", "id":"worker", "cwd":"/project"}),
        ] {
            write_lines(&child, &[header.to_string(), turn(3)]);
            assert!(drain(&child, &mut FileState::default()).is_empty());
        }
        Ok(())
    }

    #[test]
    fn codex_turns_use_session_meta_and_exclude_non_conversation_events() {
        let mut state = FileState::default();
        let header = json!({
            "type":"session_meta",
            "payload":{"id":"codex-7","cwd":"/home/dev/gizmo","cli_version":"1.2.3"}
        });
        assert!(parse_line(&header.to_string(), &mut state).is_none());

        for (kind, role) in [("user_message", "user"), ("agent_message", "assistant")] {
            let line = json!({"type":"event_msg","payload":{"type":kind,"message":BODY}});
            let event = parse_line(&line.to_string(), &mut state).unwrap();
            assert_eq!(event.host, "codex");
            assert_eq!(event.role, role);
            assert_eq!(event.session_id, "codex-7");
            assert_eq!(event.project(), "gizmo");
        }

        // The form that Codex 0.161 and 0.162 write.
        for (kind, part, role) in [
            ("UserMessage", "text", "user"),
            ("AgentMessage", "Text", "assistant"),
        ] {
            let line = json!({"timestamp":"2026-10-23T07:58:40.000Z","ordinal":7,"type":"event_msg",
                "payload":{"type":"item_completed","thread_id":"codex-7","turn_id":"t","item":{
                    "type":kind,"id":"item-1","content":[
                        {"type":"local_image","path":"/tmp/a.png"},
                        {"type":part,"text":BODY,"text_elements":[]}]}}});
            let event = parse_line(&line.to_string(), &mut state).unwrap();
            assert_eq!((event.role, event.text.as_str()), (role, BODY));
            assert_eq!(event.host_event_id.as_deref(), Some("item-1"));
        }

        let sidechain_header = json!({
            "type":"session_meta",
            "payload":{"id":"child","cwd":"/tmp/x","thread_source":{"sub_agent":{"parent_thread_id":"p"}}}
        });
        parse_line(&sidechain_header.to_string(), &mut state);
        assert!(
            parse_line(
                &json!({"type":"event_msg","payload":{"type":"agent_message","message":BODY}})
                    .to_string(),
                &mut state,
            )
            .is_none()
        );

        for child in ["subAgent", "subagent", "sub_agent"] {
            let nested = json!({"type":"session_meta","payload":{"id":"child",
                "source":{(child):{"thread_spawn":{"parent_thread_id":"parent"}}}}});
            parse_value(&nested, &mut state);
            assert!(state.sidechain, "missed source.{child}");
        }
        let ordinary = json!({"type":"session_meta", "payload":{
            "id":"main", "source":{"name":"subagent tools"}, "thread_source":"cli"}});
        parse_value(&ordinary, &mut state);
        assert!(!state.sidechain);
        for line in [
            json!({"type":"event_msg","payload":{"type":"developer_message","message":BODY}}),
            json!({"type":"event_msg","payload":{"type":"agent_reasoning","text":BODY}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","output":BODY}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":BODY}]}}),
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"Reasoning","id":"r","summary_text":[BODY]}}}),
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"McpToolCall","id":"m","tool":BODY}}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"","images":["data:image/png"]}}),
        ] {
            assert!(
                parse_line(&line.to_string(), &mut state).is_none(),
                "stored Codex noise: {line}"
            );
        }
    }

    #[test]
    fn machinery_never_becomes_a_memory() {
        let mut state = FileState::default();
        let noise = [
            // Tool output wearing the user role, which is most of a transcript.
            json!({"type":"user","sessionId":"s","cwd":"/tmp/x","message":{"role":"user",
                "content":[{"type":"tool_result","content":"58296 rows returned"}]}}),
            // Reasoning traces are not what anyone said.
            json!({"type":"assistant","sessionId":"s","cwd":"/tmp/x","message":{"role":"assistant",
                "content":[{"type":"thinking","thinking":"weighing the two options here"}]}}),
            json!({"type":"assistant","sessionId":"s","cwd":"/tmp/x","message":{"role":"assistant",
                "content":[{"type":"tool_use","name":"bash","input":{"command":"ls -la"}}]}}),
            // pi keeps tool output under a role of its own.
            json!({"type":"message","id":"m","message":{"role":"toolResult",
                "content":[{"type":"text","text":"exit status 0 and a long tail of output"}]}}),
            // Subagent chatter is not the user's conversation.
            json!({"type":"user","sessionId":"s","cwd":"/tmp/x","isSidechain":true,
                "message":{"role":"user","content":[{"type":"text","text":BODY}]}}),
            // Not a conversation line at all.
            json!({"type":"queue-operation","sessionId":"s"}),
        ];
        for line in noise {
            assert!(
                parse_line(&line.to_string(), &mut state).is_none(),
                "stored machinery: {line}"
            );
        }

        // Injected context is stripped, and what is left decides the outcome.
        let reminder = format!("<system-reminder>{BODY}</system-reminder>");
        assert!(parse_line(&claude_line("user", &reminder), &mut state).is_none());
        let mixed = format!("<system-reminder>ignore this</system-reminder>{BODY}");
        let kept = parse_line(&claude_line("user", &mixed), &mut state).unwrap();
        assert_eq!(kept.text, BODY);
        assert_eq!(strip_reminders("a<system-reminder>b"), "a");
    }

    fn claude_entry(entrypoint: &str, role: &str, text: &str) -> Value {
        let mut line: Value = serde_json::from_str(&claude_line(role, text)).unwrap();
        line["entrypoint"] = json!(entrypoint);
        line
    }

    #[test]
    fn replayed_claude_prefix_is_not_a_fresh_conversation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut history = Vec::new();
        for i in 0..10 {
            history.push(claude_entry("cli", "user", &format!("old request {i}")).to_string());
            let mut reply = claude_entry("cli", "assistant", &format!("old response {i}"));
            reply["requestId"] = json!(format!("req_syn_{i}"));
            reply["message"]["id"] = json!(format!("msg_syn_{i}"));
            history.push(reply.to_string());
        }
        for i in 0..3 {
            let path = dir.path().join(format!("session{i}.jsonl"));
            write_lines(&path, &history);
            let mut state = FileState::default();
            assert!(drain(&path, &mut state).is_empty());
            append_lines(
                &path,
                &[claude_entry("sdk-ts", "assistant", "a new reply").to_string()],
            );
            assert_eq!(drain(&path, &mut state).len(), 1);
        }
        Ok(())
    }

    #[test]
    fn only_pi_bridge_snapshots_mark_claude_mirrors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("any.jsonl");
        let pi_prompt = "You are a coding assistant running inside pi, a coding agent harness.";
        for (entrypoint, prompt, expected) in [
            ("sdk-ts", pi_prompt, 0),
            (
                "sdk-ts",
                "<active_agent name=\"worker\"/>\nIntercom orchestration channel:",
                0,
            ),
            ("sdk-ts", "<active_agent name=\"other\"/>", 2),
            ("sdk-ts", "a different app", 2),
            ("cli", pi_prompt, 2),
        ] {
            let snapshot = json!({"type":"attachment", "entrypoint":entrypoint,
                "attachment":{"type":"prompt_snapshot", "systemPrompt":[prompt]}});
            write_lines(
                &path,
                &[
                    claude_entry(entrypoint, "user", pi_prompt).to_string(),
                    snapshot.to_string(),
                    claude_entry(entrypoint, "assistant", BODY).to_string(),
                ],
            );
            let mut state = FileState::default();
            assert_eq!(drain(&path, &mut state).len(), expected);
            let mut saved = serde_json::from_str(&serde_json::to_string(&state)?)?;
            append_lines(
                &path,
                &[claude_entry(entrypoint, "user", "continue").to_string()],
            );
            assert_eq!(drain(&path, &mut saved).len(), expected / 2);
        }
        Ok(())
    }

    #[test]
    fn bridge_detection_survives_old_cursors_and_user_only_prefixes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("continued.jsonl");
        let old_prompt = claude_entry("cli", "user", "copied prompt").to_string();
        let mut synthetic = claude_entry("cli", "assistant", "copied answer");
        synthetic["requestId"] = json!("req_syn_1");
        synthetic["message"]["id"] = json!("msg_syn_1");
        let snapshot = json!({"type":"attachment", "entrypoint":"sdk-ts", "attachment":{
            "type":"prompt_snapshot", "systemPrompt":["running inside pi, a coding agent harness"]}}).to_string();
        write_lines(&path, &[old_prompt.clone(), snapshot.clone()]);
        assert!(drain(&path, &mut FileState::default()).is_empty());

        write_lines(&path, &[old_prompt, synthetic.to_string(), snapshot]);
        let mut old = FileState {
            offset: path.metadata()?.len(),
            header_scanned: true,
            ..Default::default()
        };
        append_lines(
            &path,
            &[claude_entry("sdk-ts", "assistant", "mirrored reply").to_string()],
        );
        assert!(drain(&path, &mut old).is_empty());
        append_lines(
            &path,
            &[claude_entry("cli", "user", "direct CLI again").to_string()],
        );
        assert_eq!(drain(&path, &mut old).len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn long_replays_resume_at_the_sdk_prompt_and_keep_the_original_deadline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("bridge.jsonl");
        let mut synthetic = claude_entry("cli", "assistant", "copied");
        synthetic["requestId"] = json!("req_syn_1");
        synthetic["message"]["id"] = json!("msg_syn_1");
        write_lines(&path, &vec![synthetic.to_string(); 220]);
        let prefix = path.metadata()?.len();
        let prompt = claude_entry("sdk-ts", "user", "mirrored prompt").to_string();
        append_lines(&path, &[prompt]);
        let client = reqwest::Client::new();
        let roots = [dir.path().to_path_buf()];
        let key = path.to_string_lossy().into_owned();
        let mut watch = WatchState::default();
        let url = "http://127.0.0.1:1";
        let start = std::time::UNIX_EPOCH;
        sweep(&client, url, &roots, &mut watch, false, start, false).await;
        let waiting = watch.files[&key].clone();
        assert_eq!(waiting.offset, prefix);
        assert!(matches!(
            waiting.claude_source,
            Some(ClaudeSource::Waiting(_))
        ));
        let mut restarted = serde_json::from_slice(&serde_json::to_vec(&watch)?)?;
        for initial in [true, false] {
            sweep(&client, url, &roots, &mut restarted, false, start, initial).await;
            assert_eq!(restarted.files[&key], waiting);
        }
        let snapshot = json!({"type":"attachment", "entrypoint":"sdk-ts", "attachment":{
            "type":"prompt_snapshot", "systemPrompt":["inside pi, a coding agent harness"]}});
        append_lines(&path, &[snapshot.to_string()]);
        assert!(drain(&path, restarted.files.get_mut(&key).unwrap()).is_empty());
        assert_eq!(restarted.files[&key].offset, path.metadata()?.len());
        Ok(())
    }

    #[test]
    fn old_cursors_recover_the_last_snapshot_past_a_long_cli_prefix() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("old.jsonl");
        let prompt = claude_entry("cli", "user", "old CLI turn").to_string();
        write_lines(&path, &vec![prompt; 220]);
        let mut snapshot = json!({"type":"attachment", "entrypoint":"sdk-ts", "attachment":{
            "type":"prompt_snapshot", "systemPrompt":["inside pi, a coding agent harness"]}});
        append_lines(&path, &[snapshot.to_string()]);
        let mut old = FileState {
            offset: path.metadata()?.len(),
            header_scanned: true,
            ..Default::default()
        };
        let prompt = claude_entry("sdk-ts", "user", "request").to_string();
        let reply = claude_entry("sdk-ts", "assistant", "response").to_string();
        append_lines(&path, &[prompt.clone(), reply.clone()]);
        assert!(drain(&path, &mut old).is_empty());
        snapshot["attachment"]["systemPrompt"] = json!(["a different app"]);
        append_lines(&path, &[prompt, snapshot.to_string(), reply]);
        assert_eq!(drain(&path, &mut old).len(), 2);
        Ok(())
    }

    #[test]
    fn a_resumed_read_starts_where_the_last_send_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        write_lines(&path, &[claude_line("user", BODY)]);

        let mut state = FileState::default();
        assert_eq!(drain(&path, &mut state).len(), 1);
        let after_first = state.offset;
        assert!(after_first > 0);

        // Nothing new means nothing re-sent, which is the whole point.
        assert!(drain(&path, &mut state).is_empty());

        append_lines(&path, &[claude_line("assistant", BODY)]);
        assert_eq!(drain(&path, &mut state).len(), 1);
        assert!(state.offset > after_first);

        // A restart reads the offset back from disk and stays put.
        let state_path = dir.path().join(STATE_FILE);
        let mut saved = WatchState::default();
        saved
            .files
            .insert(path.to_string_lossy().to_string(), state.clone());
        save_state(&state_path, &saved).unwrap();
        let reloaded = load_state(&state_path).unwrap();
        let mut restored = reloaded.files[&path.to_string_lossy().to_string()].clone();
        assert_eq!(restored.offset, state.offset);
        assert!(drain(&path, &mut restored).is_empty());
    }

    #[test]
    fn a_half_written_line_waits_for_its_newline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("partial.jsonl");
        write_lines(&path, &[claude_line("user", BODY)]);
        let mut state = FileState::default();
        drain(&path, &mut state);
        let settled = state.offset;

        // A transcript is appended to while we read it; consuming a fragment
        // now would drop the rest of the line forever.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(file, "{{\"type\":\"user\",\"sess").unwrap();
        file.flush().unwrap();
        assert!(drain(&path, &mut state).is_empty());
        assert_eq!(state.offset, settled);

        // Once the writer finishes the line, it is read normally.
        writeln!(file, "ionId\":\"s-1\",\"cwd\":\"/home/dev/acme\",\"message\":{{\"role\":\"user\",\"content\":\"{BODY}\"}}}}").unwrap();
        file.flush().unwrap();
        let events = drain(&path, &mut state);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text, BODY);
    }

    #[tokio::test]
    async fn locked_watch_does_not_create_a_restore_target() -> Result<()> {
        let root = tempfile::tempdir()?;
        let absent = root.path().join("data");
        let _guard = crate::acquire_watch_lock(&absent)?;
        let paths = vec![root.path().to_string_lossy().into_owned()];
        assert!(run(None, &paths, &absent, true, 5, false).await.is_err());
        assert!(!absent.exists());
        Ok(())
    }

    #[tokio::test]
    async fn idle_watch_keeps_cursor_contents_and_refreshes_heartbeat() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("state");
        let file = root.path().join("session.jsonl");
        std::fs::write(&file, "{}\n")?;
        let paths = [file.to_string_lossy().into_owned()];
        let once = || run(None, &paths, &data, true, 5, false);
        once().await?;
        let state = data.join(STATE_FILE);
        let before = std::fs::read(&state)?;
        let old = std::time::UNIX_EPOCH + Duration::from_secs(1);
        std::fs::File::options()
            .write(true)
            .open(&state)?
            .set_modified(old)?;
        once().await?;
        assert_eq!(std::fs::read(&state)?, before);
        assert!(std::fs::metadata(&state)?.modified()? > old);
        assert!(status_message(&data, Utc::now()).contains("capture: active"));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)?
            .write_all(b"{}\n")?;
        once().await?;
        let mut recovered = load_state(&state)?;
        assert!(recovered.files.is_empty());
        read_rows(
            &open_existing_cursors(&state, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?,
            &mut recovered,
        )?;
        assert_eq!(recovered.files[&paths[0]].offset, 6);
        let portable = root.path().join("export.json");
        std::fs::write(&portable, export_cursors(&data)?)?;
        assert_eq!(load_state(&portable)?.files, recovered.files);
        Ok(())
    }

    /// The watcher stops for every update. What begins in that time is new, and
    /// so is what began after the backup that was restored.
    #[tokio::test]
    async fn sessions_that_began_while_the_watcher_was_off_are_read_from_the_start() -> Result<()> {
        use axum::{Json, Router, routing::post};
        let stored = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = stored.clone();
        let app = Router::new().route(
            "/add",
            post(move |Json(body): Json<Value>| {
                let text = body["text"].as_str().unwrap_or_default().to_owned();
                sink.lock().unwrap().push(text);
                async { Json(json!({"status":"succeeded"})) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });

        let dir = tempfile::tempdir()?;
        let (data, sessions) = (dir.path().join("state"), dir.path().join("sessions"));
        std::fs::create_dir(&sessions)?;
        let paths = [sessions.to_string_lossy().into_owned()];
        let age = |path: &Path, minutes: u64| -> Result<()> {
            let at = std::time::SystemTime::now() - Duration::from_secs(minutes * 60);
            std::fs::File::options()
                .write(true)
                .open(path)?
                .set_modified(at)?;
            Ok(())
        };
        let file = |name: &str| sessions.join(name);
        let once = async |data: &Path| run(Some(&url), &paths, data, true, 5, false).await;

        write_lines(
            &file("before.jsonl"),
            &[claude_line("user", "before the installation")],
        );
        age(&file("before.jsonl"), 60)?;
        once(&data).await?;
        assert!(stored.lock().unwrap().is_empty());

        write_lines(
            &file("off.jsonl"),
            &[claude_line("user", "written while it was off")],
        );
        // An old archive copied in keeps its own time and stays out.
        write_lines(
            &file("archive.jsonl"),
            &[claude_line("user", "an old archive")],
        );
        age(&file("archive.jsonl"), 60)?;
        once(&data).await?;
        assert_eq!(stored.lock().unwrap().len(), 1);
        assert!(stored.lock().unwrap()[0].contains("while it was off"));

        // Restore yesterday's export into a fresh folder, whose files are new.
        let restored = dir.path().join("restored");
        std::fs::create_dir(&restored)?;
        std::fs::write(restored.join(STATE_FILE), export_cursors(&data)?)?;
        write_lines(
            &file("later.jsonl"),
            &[claude_line("user", "after the backup")],
        );
        once(&restored).await?;
        assert_eq!(stored.lock().unwrap().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn first_seen_partial_line_starts_at_its_last_complete_newline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("first-partial.jsonl");
        let first = claude_line("user", "old complete turn");
        let second = claude_line("assistant", "new completed turn");
        let split = second.len() / 2;
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "{first}").unwrap();
        write!(file, "{}", &second[..split]).unwrap();
        file.flush().unwrap();

        let expected_offset = first.len() as u64 + 1;
        let mut state = WatchState::default();
        let client = reqwest::Client::new();
        assert_eq!(
            sweep(
                &client,
                "http://127.0.0.1:1",
                &[dir.path().to_path_buf()],
                &mut state,
                false,
                std::time::SystemTime::now(),
                true,
            )
            .await,
            (0, vec![path.to_string_lossy().into_owned()])
        );
        let entry = state
            .files
            .get_mut(path.to_string_lossy().as_ref())
            .unwrap();
        assert_eq!(entry.offset, expected_offset);

        writeln!(file, "{}", &second[split..]).unwrap();
        file.flush().unwrap();
        let events = drain(&path, entry);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text, "new completed turn");
    }

    #[tokio::test]
    async fn first_prompt_between_polls_survives_an_unavailable_server() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("session.jsonl");
        let roots = [dir.path().to_path_buf()];
        let mut state = WatchState::default();
        let client = reqwest::Client::new();
        let started = std::time::UNIX_EPOCH;
        let url = "http://127.0.0.1:1";
        sweep(&client, url, &roots, &mut state, false, started, true).await;
        write_lines(&file, &[claude_line("user", "keep the backup")]);
        sweep(&client, url, &roots, &mut state, false, started, false).await;
        let entry = state
            .files
            .get_mut(file.to_string_lossy().as_ref())
            .expect("new file");
        assert_eq!(entry.offset, 0);
        append_lines(&file, &[claude_line("assistant", "understood")]);
        let turns = drain(&file, entry);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].text, "keep the backup");
        assert!(drain(&file, entry).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn sweep_keeps_pi_once_and_continues_after_a_discovered_file_disappears() -> Result<()> {
        use axum::{Json, Router, routing::post};
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir()?;
        let file = |name: &str| dir.path().join(format!("{name}.jsonl"));
        let gone = file("b");
        let received = Arc::new(Mutex::new(Vec::new()));
        let calls = received.clone();
        let app = Router::new().route(
            "/add",
            post(move |Json(body): Json<Value>| {
                let mut calls = calls.lock().unwrap();
                if calls.is_empty() {
                    std::fs::remove_file(&gone).unwrap(); // discovered, not yet opened
                }
                calls.push(body["metadata"]["adapter"].clone());
                async { Json(json!({"status":"succeeded"})) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let mut state = WatchState::default();
        let roots = [dir.path().to_owned()];
        let start = std::time::UNIX_EPOCH;
        sweep(&client, &url, &roots, &mut state, false, start, true).await;
        write_lines(&file("a"), &[claude_line("user", "real CLI")]);
        write_lines(&file("b"), &[claude_line("user", "vanished")]);
        state.files.insert(
            file("b").to_string_lossy().into_owned(),
            FileState::default(),
        );
        write_lines(
            &file("c"),
            &[claude_entry("sdk-ts", "user", BODY).to_string()],
        );
        write_lines(
            &file("e"),
            &[claude_entry("sdk-ts", "user", "independent app").to_string()],
        );
        write_lines(
            &file("f"),
            &[claude_entry("cli", "user", "replayed prompt").to_string()],
        );
        write_lines(
            &file("g"),
            &[claude_entry("sdk-ts", "user", "short-lived app").to_string()],
        );
        write_lines(
            &file("d"),
            &[
                json!({"type":"session", "id":"pi", "cwd":"/home/dev/acme"}).to_string(),
                json!({"type":"message", "message":{"role":"user", "content":BODY}}).to_string(),
            ],
        );
        let (stored, _) = sweep(&client, &url, &roots, &mut state, false, start, false).await;
        assert_eq!(stored, 2);
        assert_eq!(*received.lock().unwrap(), ["claude-code", "pi"]);
        assert_eq!(state.files[file("b").to_str().unwrap()].offset, 0);
        assert_eq!(state.files[file("c").to_str().unwrap()].offset, 0);
        for name in ["c", "f"] {
            append_lines(&file(name), &[json!({"type":"attachment", "entrypoint":"sdk-ts", "attachment":{
                "type":"prompt_snapshot", "systemPrompt":["running inside pi, a coding agent harness"]}}).to_string()]);
        }
        let gone_len = file("g").metadata()?.len();
        std::fs::remove_file(file("g"))?;
        assert!(!serde_json::to_string(&state)?.contains("short-lived app"));
        for name in ["e", "g"] {
            let other = state.files.get_mut(file(name).to_str().unwrap()).unwrap();
            assert!(matches!(
                other.claude_source,
                Some(ClaudeSource::Waiting(_))
            ));
            other.claude_source = Some(ClaudeSource::Waiting(
                Utc::now() - chrono::Duration::seconds(6),
            ));
        }
        let (stored, _) = sweep(&client, &url, &roots, &mut state, false, start, false).await;
        assert_eq!(stored, 2);
        assert_eq!(state.files[file("g").to_str().unwrap()].offset, gone_len);
        let (stored, _) = sweep(&client, &url, &roots, &mut state, false, start, false).await;
        assert_eq!(stored, 0);
        assert_eq!(
            state.files[file("c").to_str().unwrap()].offset,
            file("c").metadata()?.len()
        );
        assert_eq!(
            state.files[file("e").to_str().unwrap()].offset,
            file("e").metadata()?.len()
        );
        server.abort();
        Ok(())
    }

    #[test]
    fn bounded_line_reader_consumes_oversized_records_without_allocating_them() {
        let input = format!("{}\nnext\n", "x".repeat(128));
        let mut reader = BufReader::new(input.as_bytes());
        let mut buf = Vec::new();
        let first = read_bounded_line(&mut reader, &mut buf, 32).unwrap();
        assert_eq!(
            first,
            BoundedLine {
                bytes_read: 129,
                complete: true,
                oversized: true,
            }
        );
        assert_eq!(buf.len(), 32);
        let second = read_bounded_line(&mut reader, &mut buf, 32).unwrap();
        assert!(second.complete && !second.oversized);
        assert_eq!(buf, b"next\n");
        assert_eq!(MAX_JSONL_LINE_BYTES, 16 * 1024 * 1024);
    }

    #[test]
    fn a_shrunken_file_does_not_resend_retained_turns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rotated.jsonl");
        write_lines(
            &path,
            &[claude_line("user", BODY), claude_line("assistant", BODY)],
        );
        let mut state = FileState::default();
        assert_eq!(drain(&path, &mut state).len(), 2);

        write_lines(&path, &[claude_line("user", BODY)]);
        assert!(drain(&path, &mut state).is_empty());
        assert_eq!(state.offset, std::fs::metadata(&path).unwrap().len());
    }

    fn pi_record(id: &str, text: &str) -> String {
        json!({"type":"message","id":id,"message":{"role":"user","content":text}}).to_string()
    }

    #[tokio::test]
    async fn a_rewrite_checks_the_header_even_when_the_file_did_not_shrink() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("reused.jsonl");
        let roots = [dir.path().to_owned()];
        let key = path.to_string_lossy().into_owned();
        let header =
            |id: &str| json!({"type":"session","id":id,"cwd":format!("/{id}")}).to_string();
        let client = reqwest::Client::new();
        for extra in [false, true] {
            write_lines(&path, &[header("old"), pi_record("a", "old request")]);
            let mut watch = WatchState::default();
            let started = std::time::SystemTime::now();
            sweep(
                &client,
                "http://127.0.0.1:1",
                &roots,
                &mut watch,
                false,
                started,
                true,
            )
            .await;
            let mut records = vec![header("new"), pi_record("a", "new request")];
            if extra {
                records.push(pi_record("b", "one more"));
            }
            write_lines(&path, &records);
            // The unavailable server leaves the first unsent event at the cursor.
            sweep(
                &client,
                "http://127.0.0.1:1",
                &roots,
                &mut watch,
                false,
                started,
                false,
            )
            .await;
            let events = drain(&path, watch.files.get_mut(&key).unwrap());
            assert_eq!(events.len(), records.len() - 1);
            assert_eq!(events[0].text, "new request");
            assert!(
                events
                    .iter()
                    .all(|e| e.session_id == "new" && e.project() == "new")
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn prune_and_truncate_keep_the_baseline_and_only_send_new_ids() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("prune.jsonl");
        let header = json!({"type":"session", "id":"original"}).to_string();
        let image = |part: Value| {
            json!({"type":"message","id":"image","message":{"role":"user",
            "content":[{"type":"text","text":"inspect this"},part]}})
            .to_string()
        };
        let mut lines = vec![
            header,
            image(json!({"type":"image","data":"a".repeat(1024)})),
        ];
        lines.extend((0..30).map(|i| pi_record(&format!("id-{i}"), "repeat")));
        write_lines(&path, &lines);
        let mut watch = WatchState::default();
        let client = reqwest::Client::new();
        let roots = [dir.path().to_owned()];
        sweep(
            &client,
            "http://127.0.0.1:1",
            &roots,
            &mut watch,
            false,
            std::time::SystemTime::now(),
            true,
        )
        .await;
        let key = path.to_string_lossy();
        let serialized = serde_json::to_string(&watch.files[key.as_ref()])?;
        assert!(!serialized.contains("inspect this"));
        let mut state: FileState = serde_json::from_str(&serialized)?;
        lines[1] = image(json!({"type":"text","text":"[image removed after compaction]"}));
        lines.push(pi_record("next", "repeat"));
        let replacement = dir.path().join("prune.tmp");
        write_lines(&replacement, &lines);
        std::fs::rename(replacement, &path)?;
        let events = drain(&path, &mut state);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].host_event_id.as_deref(), Some("next"));
        write_lines(&path, &[]);
        assert!(drain(&path, &mut state).is_empty());
        write_lines(&path, &lines[..25]);
        assert!(drain(&path, &mut state).is_empty());
        append_lines(&path, &[pi_record("after-cut", "repeat")]);
        assert_eq!(drain(&path, &mut state).len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn live_copy_of_a_known_session_keeps_only_unseen_turns() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("original.jsonl");
        let copy = dir.path().join("copy.jsonl");
        let header = json!({"type":"session", "id":"existing"}).to_string();
        write_lines(&path, &[header, pi_record("1", "before copy")]);
        let roots = [dir.path().to_owned()];
        let client = reqwest::Client::new();
        let mut state = WatchState::default();
        let url = "http://127.0.0.1:1";
        sweep(
            &client,
            url,
            &roots,
            &mut state,
            false,
            std::time::SystemTime::now(),
            true,
        )
        .await;
        std::fs::copy(&path, &copy)?;
        append_lines(&copy, &[pi_record("2", "after copy")]);
        sweep(
            &client,
            url,
            &roots,
            &mut state,
            false,
            std::time::UNIX_EPOCH,
            false,
        )
        .await;
        let events = drain(&copy, state.files.get_mut(copy.to_str().unwrap()).unwrap());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text, "after copy");
        Ok(())
    }

    #[test]
    fn a_legacy_cursor_beyond_eof_baselines_the_surviving_prefix() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("legacy.jsonl");
        let header = json!({"type":"session","id":"same"}).to_string();
        write_lines(&path, &[header.clone(), pi_record("old", "before upgrade")]);
        let mut state: FileState = serde_json::from_value(json!({
            "offset": path.metadata()?.len() + 500,
            "session_id": "same", "header_scanned": true
        }))?;
        assert!(drain(&path, &mut state).is_empty());
        append_lines(&path, &[pi_record("new", "after upgrade")]);
        assert_eq!(drain(&path, &mut state).len(), 1);
        write_lines(&path, &[header, pi_record("old", "before upgrade")]);
        assert!(drain(&path, &mut state).is_empty());
        Ok(())
    }

    #[test]
    fn same_session_replacement_cannot_reuse_a_server_event_id() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("same.jsonl");
        let mut state = FileState::default();
        write_lines(&path, &[pi_record("a", "abc")]);
        let before = drain(&path, &mut state);
        write_lines(&path, &[pi_record("b", "def")]);
        let after = drain(&path, &mut state);
        assert_eq!(after.len(), 1);
        assert_ne!(before[0].event_id, after[0].event_id);
        Ok(())
    }

    #[test]
    fn identity_is_recovered_when_reading_resumes_past_the_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pi.jsonl");
        let message = json!({
            "type": "message",
            "id": "m-1",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": BODY }] }
        })
        .to_string();
        write_lines(
            &path,
            &[
                json!({"type":"session","id":"pi-42","cwd":"/home/dev/acme"}).to_string(),
                message.clone(),
            ],
        );

        // A fresh process knows the offset but not who was talking, because the
        // header sits behind it.
        let mut state = FileState {
            offset: std::fs::metadata(&path).unwrap().len(),
            ..Default::default()
        };
        append_lines(&path, &[message]);
        let events = drain(&path, &mut state);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].session_id, "pi-42");
        assert_eq!(events[0].project(), "acme");
    }

    #[test]
    fn long_turns_are_completely_split_in_order_after_redaction() {
        let secret = "sk-abcdefghijklmnopqrstuvwxyz";
        let text = format!("{}\n{} tail", "한".repeat(MAX_TEXT_CHARS + 10), secret);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.jsonl");
        write_lines(&path, &[claude_line("assistant", &text)]);
        let event = drain(&path, &mut FileState::default()).remove(0);
        let documents = event.documents();
        assert_eq!(documents.len(), 2);
        let rebuilt = documents
            .iter()
            .map(|part| part.strip_prefix("Assistant answered: ").unwrap())
            .collect::<String>();
        assert_eq!(
            rebuilt,
            format!(
                "{}\n[REDACTED_SECRET] tail",
                "한".repeat(MAX_TEXT_CHARS + 10)
            )
        );
        assert!(!rebuilt.contains(secret));
        assert!(documents[0].chars().count() > documents[1].chars().count());
    }

    #[test]
    fn every_non_empty_visible_text_is_storable() {
        for kept in [
            "404", "x7", "deadbeef", "/a", "E1", "42", "ok", "YES", "thanks", "go on",
        ] {
            assert!(is_storable(kept), "dropped visible text: {kept}");
            assert_eq!(
                parse_line(&claude_line("user", kept), &mut FileState::default())
                    .unwrap()
                    .text,
                kept
            );
        }
        for dropped in ["", "  ", "\n\t"] {
            assert!(!is_storable(dropped), "kept empty text: {dropped:?}");
        }
    }

    #[test]
    fn version_one_state_rescans_real_pi_parent_session_headers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("child.jsonl");
        let message = json!({
            "type":"message",
            "id":"m-1",
            "message":{"role":"assistant","content":[{"type":"text","text":BODY}]}
        })
        .to_string();
        write_lines(
            &path,
            &[
                json!({"type":"session","id":"child","cwd":"/tmp/x","parentSession":"parent"})
                    .to_string(),
                message.clone(),
            ],
        );
        let old_offset = std::fs::metadata(&path).unwrap().len();
        let state_path = dir.path().join(STATE_FILE);
        let mut old_state = WatchState {
            version: 1,
            ..Default::default()
        };
        old_state.files.insert(
            path.to_string_lossy().to_string(),
            FileState {
                offset: old_offset,
                session_id: Some("child".into()),
                cwd: Some("/tmp/x".into()),
                sidechain: false,
                header_scanned: false,
                ..Default::default()
            },
        );
        save_state(&state_path, &old_state).unwrap();

        let mut upgraded = load_state(&state_path).unwrap();
        assert_eq!(upgraded.version, STATE_VERSION);
        let entry = upgraded
            .files
            .get_mut(path.to_string_lossy().as_ref())
            .unwrap();
        assert!(!entry.header_scanned);
        assert!(drain(&path, entry).is_empty());
        assert!(entry.header_scanned);
        assert!(entry.sidechain);
        append_lines(&path, &[message]);
        assert!(drain(&path, entry).is_empty());
    }

    #[test]
    fn load_state_only_defaults_when_the_file_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        let state = load_state(&missing).unwrap();
        assert_eq!(state.version, STATE_VERSION);
        assert!(state.files.is_empty());

        let unreadable = dir.path().join("state-directory");
        std::fs::create_dir(&unreadable).unwrap();
        assert!(load_state(&unreadable).is_err());
    }

    #[test]
    fn status_reports_active_stale_and_missing_watchers() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        assert!(status_message(dir.path(), now).contains("not started"));

        let state_path = dir.path().join(STATE_FILE);
        let active = WatchState {
            version: STATE_VERSION,
            heartbeat_at: Some(now - chrono::Duration::seconds(10)),
            last_stored_at: Some(now - chrono::Duration::seconds(20)),
            interval_secs: 5,
            ..Default::default()
        };
        save_state(&state_path, &active).unwrap();
        let message = status_message(dir.path(), now);
        assert!(message.contains("capture: active"));
        assert!(message.contains("last stored"));

        let stale = WatchState {
            heartbeat_at: Some(now - chrono::Duration::minutes(6)),
            ..active
        };
        save_state(&state_path, &stale).unwrap();
        assert!(status_message(dir.path(), now).contains("WARNING stale"));
    }

    #[test]
    fn malformed_or_future_state_fails_without_changing_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let state_path = dir.path().join(STATE_FILE);
        let malformed = br#"{"version":2,"files":{"session":{"offset":73}}"#;
        std::fs::write(&state_path, malformed).unwrap();
        assert!(load_state(&state_path).is_err());
        assert_eq!(std::fs::read(&state_path).unwrap(), malformed);

        let future = json!({
            "version": ROW_STATE_VERSION + 1,
            "files": {"session": {"offset": 91}}
        })
        .to_string();
        std::fs::write(&state_path, &future).unwrap();
        assert!(load_state(&state_path).is_err());
        assert_eq!(std::fs::read_to_string(&state_path).unwrap(), future);
    }

    #[test]
    fn reused_host_event_ids_still_produce_distinct_retry_stable_identities() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude.jsonl");
        write_lines(
            &path,
            &[
                claude_line("user", "first document"),
                claude_line("assistant", "second document"),
            ],
        );

        let first_pass = drain(&path, &mut FileState::default());
        let retry_pass = drain(&path, &mut FileState::default());
        assert_eq!(first_pass.len(), 2);
        assert_eq!(first_pass[0].host_event_id.as_deref(), Some("u-1"));
        assert_eq!(first_pass[1].host_event_id.as_deref(), Some("u-1"));
        assert_ne!(first_pass[0].event_id, first_pass[1].event_id);
        assert_eq!(first_pass[0].event_id, retry_pass[0].event_id);
        assert_eq!(first_pass[1].event_id, retry_pass[1].event_id);
        assert_ne!(first_pass[0].text, first_pass[1].text);
    }

    #[test]
    fn repeated_identical_turns_get_distinct_fallback_identities() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pi.jsonl");
        let line = json!({
            "type":"message",
            "message":{"role":"user","content":[{"type":"text","text":"404"}]}
        })
        .to_string();
        write_lines(&path, &[line.clone(), line]);
        let events = drain(&path, &mut FileState::default());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].text, events[1].text);
        assert_ne!(events[0].event_id, events[1].event_id);
        assert!(
            events
                .iter()
                .all(|event| !event.event_id.contains(path.to_string_lossy().as_ref()))
        );
    }

    #[tokio::test]
    async fn failed_2xx_is_retried_and_duplicate_success_advances_offset() {
        use axum::{Json, Router, routing::post};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let calls = Arc::new(AtomicUsize::new(0));
        let server_calls = calls.clone();
        let app = Router::new().route(
            "/add",
            post(move || {
                let attempt = server_calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    if attempt == 0 {
                        Json(json!({"status":"failed"}))
                    } else {
                        Json(json!({"status":"deduplicated"}))
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("retry.jsonl");
        write_lines(&path, &[claude_line("user", BODY)]);
        let mut state = FileState::default();
        let client = reqwest::Client::new();
        let base_url = format!("http://{address}");

        assert!(
            drain_file(&client, &base_url, &path, &mut state, true)
                .await
                .is_err()
        );
        assert_eq!(
            state.offset, 0,
            "failed JSON status must not consume the line"
        );
        assert_eq!(
            drain_file(&client, &base_url, &path, &mut state, true)
                .await
                .unwrap(),
            1
        );
        assert_eq!(state.offset, std::fs::metadata(&path).unwrap().len());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn history_preview_and_replay_are_complete_and_fail_closed() {
        use axum::{Json, Router, routing::post};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let received = calls.clone();
        let app = Router::new().route(
            "/add",
            post(move || {
                let attempt = received.fetch_add(1, Ordering::SeqCst);
                async move {
                    Json(json!({"status": match attempt {
                        0 => "failed", 1 => "succeeded", _ => "deduplicated"
                    }}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.jsonl");
        write_lines(
            &path,
            &[
                claude_line("user", "앞부분 질문"),
                json!({"ignored": "x".repeat(MAX_BYTES_PER_CYCLE as usize)}).to_string(),
                claude_line("assistant", "뒷부분 해결 기록"),
            ],
        );
        // Do not consume a concurrently written, incomplete final record.
        write!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap(),
            "{{unfinished"
        )
        .unwrap();
        let paths = vec![path.to_string_lossy().to_string()];
        let preview = import_history(Some(&url), &paths, true).await.unwrap();
        assert_eq!(preview["mode"], "preview");
        assert_eq!(preview["eligible_chunks"], 2);
        assert_eq!(preview["files"][0]["eligible_turns"], 2);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "preview must never contact the server"
        );
        assert!(import_history(Some(&url), &paths, false).await.is_err());
        let imported = import_history(Some(&url), &paths, false).await.unwrap();
        assert_eq!(
            imported["eligible_chunks"], 2,
            "replay must continue beyond one 4MiB cycle"
        );
        assert_eq!(imported["new_chunks"], 1);
        assert_eq!(imported["skipped_chunks"], 1);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(!dir.path().join(STATE_FILE).exists());
        server.abort();
    }

    #[tokio::test]
    async fn history_import_requires_explicit_existing_absolute_paths() {
        assert!(import_history(None, &[], true).await.is_err());
        assert!(
            import_history(None, &["relative.jsonl".into()], true)
                .await
                .is_err()
        );
        let dir = tempfile::tempdir().unwrap();
        let missing = dir
            .path()
            .join("missing.jsonl")
            .to_string_lossy()
            .to_string();
        assert!(import_history(None, &[missing], true).await.is_err());
        assert!(
            import_history(None, &[dir.path().to_string_lossy().to_string()], true)
                .await
                .is_err()
        );
    }

    #[test]
    fn default_roots_use_the_platform_separator() {
        let foreign = if cfg!(windows) { '/' } else { '\\' };
        let roots = default_roots();
        assert_eq!(roots.len(), DEFAULT_ROOTS.len());
        assert!(
            roots
                .iter()
                .all(|root| !root.to_string_lossy().contains(foreign))
        );
    }

    #[test]
    fn discovery_finds_transcripts_and_ignores_everything_else() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("project-a");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("a.jsonl"), "").unwrap();
        std::fs::write(dir.path().join("notes.md"), "").unwrap();
        std::fs::write(dir.path().join("state.json"), "").unwrap();

        let found = discover(&[dir.path().to_path_buf(), dir.path().join("missing")]);
        assert_eq!(found, vec![nested.join("a.jsonl")]);
    }
}
