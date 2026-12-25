use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Buckets that hold soft-deleted (`_trash`) or replaced (`_superseded`) rows.
/// They stay addressable by id for restore, but must never appear in a count,
/// listing, collection view, or search scope shown to a user.
pub const INTERNAL_PROJECTS: &[&str] = &["_trash", "_superseded"];

/// SQL predicate selecting only user-visible chunks. Kept next to
/// [`INTERNAL_PROJECTS`] so the storage layer and the API filter agree; the
/// `internal_bucket_filters_agree` test proves they stay in sync.
pub const VISIBLE_CHUNKS_SQL: &str = "project NOT IN ('_trash','_superseded')";

pub fn is_internal_project(project: &str) -> bool {
    INTERNAL_PROJECTS.contains(&project.trim())
}

/// Collections that hold task cards. A card's text is shown to the model as the
/// user's standing instructions, so only the task-card code writes here; the
/// general memory write paths refuse these names.
pub const TASK_CARD_PROJECTS: &[&str] = &["task-cards", "task-cards-done"];

pub fn is_task_card_project(project: &str) -> bool {
    TASK_CARD_PROJECTS.contains(&project.trim())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryChunk {
    pub id: String,
    pub project: String,
    pub document: String,
    pub embedding: Option<Vec<f32>>,
    pub metadata: Metadata,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One captured transcript session. Turns are neighbours only inside one
/// (the same rule as `Database::transcript_neighbors`): same project, session
/// id, `*.transcript` source and working directory.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TranscriptSession {
    pub project: String,
    pub session_id: String,
    pub source: String,
    pub cwd: Option<String>,
}

impl TranscriptSession {
    /// None for a saved memory and for anything that is not a captured turn.
    pub fn new(
        project: &str,
        session_id: &str,
        source: Option<&str>,
        cwd: Option<&str>,
    ) -> Option<Self> {
        let source = source.filter(|source| source.ends_with(".transcript"))?;
        if session_id.trim().is_empty() || is_internal_project(project) {
            return None;
        }
        Some(Self {
            project: project.to_string(),
            session_id: session_id.to_string(),
            source: source.to_string(),
            cwd: cwd.map(str::to_string),
        })
    }

    pub fn of(chunk: &MemoryChunk) -> Option<Self> {
        Self::new(
            &chunk.project,
            &chunk.metadata.session_id,
            chunk.metadata.source.as_deref(),
            chunk.metadata.cwd.as_deref(),
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metadata {
    #[serde(default)]
    pub chunk_type: ChunkType,
    #[serde(default)]
    pub importance: Importance,
    /// Optional semantic category (failure/correction/insight/...).
    /// Stored in the metadata JSON blob; `#[serde(default)]` keeps legacy rows
    /// (written before this field existed) deserializing as `General`.
    #[serde(default)]
    pub category: MemoryCategory,
    #[serde(default)]
    pub session_id: String,
    /// Absolute working directory of the client that produced this chunk.
    /// Lets us distinguish e.g. `/mnt/c/Users/root/projA` from `/home/x/projA`
    /// (both would collapse to `projA` as project basename).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Server-written authorization scope, retained when a row is hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_project: Option<String>,
    /// Legacy session-lineage metadata retained for row and transcript compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Host integration that produced this memory (`pi`, `claude-code`,
    /// `codex`, `generic-http`, ...). Kept separate from `source` so adapters
    /// can identify themselves without changing the semantic source label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_version: Option<String>,
    /// Product-facing semantic kind. Legacy rows default to `record`.
    #[serde(default)]
    pub memory_kind: MemoryKind,
    /// Optional confidence assigned by an importer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    /// Caller-reported coding approach, never independently verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approach: Option<Approach>,
    /// Explicitly selected working-file fingerprints, not proof a solution works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_evidence: Option<crate::code_evidence::CodeEvidence>,
    /// Provenance and replacement links used by structured memory workflows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<String>,
    /// RFC 3339 time a person last confirmed in the memnest UI that this memory
    /// still holds. Written only by `POST /reviewed`; `verified_at` is a caller
    /// report that any client may set. Never read by ranking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    /// When a captured turn was said. It becomes the record's date and is not
    /// stored a second time in the metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub raw_chunk: Option<String>,
    #[serde(default)]
    pub access_count: i64,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Legacy schema field. Public memory operations reject true; sensitive
    /// values belong in the encrypted secret vault.
    #[serde(default)]
    pub sensitive: bool,
    /// When true, automatic TTL expiry is suppressed for this chunk regardless
    /// of its age or chunk_type. Pinned chunks must be deleted explicitly.
    #[serde(default)]
    pub pinned: bool,
    /// Set when a chunk is soft-deleted to `_trash`. Holds the project it
    /// originally belonged to so `/restore` can move it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_project: Option<String>,
    /// RFC 3339 timestamp of when the chunk was moved to `_trash`.
    /// The trash GC hard-deletes rows whose `trashed_at` is older than 30 days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at: Option<String>,
}

/// Untrusted caller report; evidence text is not proof of correctness.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approach {
    pub status: ApproachStatus,
    pub applicability: String,
    #[serde(default)]
    pub evidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApproachStatus {
    Proposed,
    Failed,
    ReportedSuccess,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChunkType {
    #[default]
    AutoLog,
    Manual,
    Filtered,
    Consolidated,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Importance {
    #[default]
    Log,
    Knowledge,
    Decision,
    Preference,
}

/// Semantic category supplied by clients. The engine stores and returns it
/// without classifying memory content.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCategory {
    #[default]
    General,
    Failure,
    Correction,
    Insight,
    Preference,
    Convention,
    ToolQuirk,
}

/// Stable cross-platform memory kinds. Adapters may classify memories, but the
/// core never requires a specific agent runtime.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    #[default]
    Record,
    Fact,
    Rule,
    Procedure,
}

/// Encrypted secret entry (PAT, API key, password, etc.).
/// `value` is always stored AES-GCM encrypted on disk; `get_secret` returns
/// plaintext after automatic decryption. `kind` is a free-form classifier
/// ("github_pat", "openai_key", "ssh_pass", ...) used for filtering only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Secret {
    pub key: String,
    #[serde(default)]
    pub kind: String,
    pub value: String,
    #[serde(default)]
    pub note: String,
    pub updated: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessingJob {
    pub id: String,
    pub operation: String,
    pub target_id: String,
    pub state: String,
    pub canonical_id: Option<String>,
    pub adapter: String,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OperationsSummary {
    /// Search counters come from process memory, not from storage, so they
    /// reset on restart and never imply that query text was kept on disk.
    pub searches_since_start: usize,
    pub average_search_ms: f64,
    pub max_search_ms: u64,
    pub queued_jobs: usize,
    pub running_jobs: usize,
    pub failed_jobs: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionStat {
    pub name: String,
    pub chunk_count: usize,
    /// Manual chunks (`chunk_type == "manual"`). High-signal, human-curated.
    #[serde(default)]
    pub manual_count: usize,
    /// Autolog chunks (`chunk_type == "auto_log"`). Tool-call dumps, noisy.
    #[serde(default)]
    pub autolog_count: usize,
    /// Collection kind, read from `collection_meta` or inferred from the name.
    /// `playbook` | `project` | `autolog` | `archive`.
    #[serde(default = "default_kind")]
    pub kind: String,
    /// Free-form description from `collection_meta`. No API route returns it.
    #[serde(default)]
    pub description: String,
    /// Sum of document byte lengths for all chunks in this collection.
    #[serde(default)]
    pub text_bytes: u64,
}

fn default_kind() -> String {
    "project".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_bucket_filters_agree() {
        for project in INTERNAL_PROJECTS {
            assert!(is_internal_project(project));
            assert!(
                VISIBLE_CHUNKS_SQL.contains(&format!("'{project}'")),
                "{project} missing from VISIBLE_CHUNKS_SQL"
            );
        }
        assert!(!is_internal_project("root"));
        assert!(!is_internal_project("playbook"));
    }

    #[test]
    fn metadata_missing_pinned_deserializes_as_false() {
        // Old DB rows stored before the `pinned` field existed must still load.
        let json = r#"{"chunk_type":"auto_log","importance":"log","category":"general","session_id":"","truncated":false,"access_count":0,"keywords":[],"sensitive":false}"#;
        let meta: Metadata = serde_json::from_str(json).expect("deserialize");
        assert!(!meta.pinned, "pinned must default to false for legacy rows");
        assert_eq!(meta.memory_kind, MemoryKind::Record);
    }

    #[test]
    fn metadata_pinned_true_round_trips() {
        let meta = Metadata {
            pinned: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&meta).unwrap();
        let meta2: Metadata = serde_json::from_str(&json).unwrap();
        assert!(meta2.pinned);
    }
}
