use crate::models::*;
use crate::workspace::WorkspaceIdentity;
use anyhow::Result;
use chrono::Utc;
use half::{f16, slice::HalfFloatSliceExt};
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json;
use std::collections::HashSet;
use std::path::Path;

/// Seeded collection metadata. INSERT OR IGNORE preserves later user edits.
/// (name, kind, description)
/// Two kinds only:
///   - playbook : cross-project manual notes (lessons, prefs, decisions)
///   - project  : per-cwd bucket for conversation turns captured by `memnest watch`
const DEFAULT_COLLECTION_META: &[(&str, &str, &str)] = &[
    (
        "playbook",
        "playbook",
        "Cross-project manual store. Lessons, preferences, and decisions, searchable from anywhere.",
    ),
    (
        "root",
        "project",
        "Root bucket used when the project cwd cannot be determined. Conversation turns captured by `memnest watch` land here.",
    ),
    (
        "default",
        "project",
        "Fallback for writes that carry no cwd metadata at all.",
    ),
    (
        "global",
        "project",
        "Legacy bucket. Lessons now go to playbook.",
    ),
];

/// Classifies a collection that has no `collection_meta` row yet, so legacy
/// collections report a kind without the user labelling each one by hand.
/// The name decides it: there are only two kinds, `playbook` for the shared
/// cross-project bucket and `project` for a per-cwd workspace. An earlier
/// version also took the manual and autolog counts and never read them.
fn infer_collection_kind(name: &str) -> String {
    if name == "playbook" {
        "playbook".to_string()
    } else {
        "project".to_string()
    }
}

fn is_transcript_id(id: &str) -> bool {
    id.strip_prefix("transcript_")
        .is_some_and(|digest| digest.len() == 32 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub const UNAUTHENTICATED_ACTOR: &str = "unauthenticated";
const MAX_UNAUTHENTICATED_EVENTS: i64 = 1000;

pub struct Database {
    pool: Pool<SqliteConnectionManager>,
}

/// One eligibility set for keyword and vector retrieval. Missing vectors are still text-searchable.
#[derive(Default)]
pub(crate) struct SearchPool {
    pub ids: Vec<String>,
    pub vectors: Vec<(String, f32)>,
}

#[derive(Clone, Copy)]
pub(crate) struct SearchFilter<'a> {
    pub projects: Option<&'a [String]>,
    pub durable_only: bool,
    pub category: Option<&'a str>,
    pub exclude_reserved: bool,
    pub exclude_cards: bool,
    pub recent_match: Option<&'a (dyn Fn(&str) -> bool + Sync)>,
    pub semantic_cutoff: Option<f32>,
}

impl Database {
    pub async fn new(data_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let db_path = data_dir.join("memory.db");
        // Per connection: the pool replaces connections after a while, and a setting
        // made on the first one alone is lost with it. `synchronous` keeps SQLite's
        // FULL default, so a saved memory survives a power loss.
        let manager = SqliteConnectionManager::file(&db_path).with_init(|conn| {
            conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA mmap_size = 30000000000;")
        });
        let pool = Pool::new(manager)?;
        let conn = pool.get()?;

        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;

            CREATE TABLE IF NOT EXISTS access_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                created_at TEXT NOT NULL,
                actor TEXT NOT NULL,
                action TEXT NOT NULL,
                outcome TEXT NOT NULL,
                target_ids TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_access_events_created ON access_events(created_at);

            CREATE TABLE IF NOT EXISTS chunks (
                id TEXT PRIMARY KEY,
                project TEXT NOT NULL,
                document TEXT NOT NULL,
                embedding BLOB,
                metadata TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_chunks_project ON chunks(project);
            CREATE INDEX IF NOT EXISTS idx_chunks_created ON chunks(created_at);
            CREATE INDEX IF NOT EXISTS idx_chunks_project_created ON chunks(project, created_at DESC);

            -- Opaque event IDs only: prevent a purged transcript from returning
            -- when its external source is replayed. No content or provenance.
            CREATE TABLE IF NOT EXISTS transcript_tombstones (
                id TEXT PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS workspaces (
                id TEXT PRIMARY KEY,
                display_name TEXT NOT NULL,
                legacy_project TEXT,
                first_seen_at TEXT NOT NULL,
                last_seen_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_workspaces_legacy
                ON workspaces(legacy_project);

            CREATE TABLE IF NOT EXISTS secrets (
                key TEXT PRIMARY KEY,
                kind TEXT NOT NULL DEFAULT '',
                value TEXT NOT NULL,
                note TEXT NOT NULL DEFAULT '',
                updated TEXT NOT NULL
            );

            -- Per-collection metadata: kind + free-form description. Read by collection_stats; no API route returns it.
            CREATE TABLE IF NOT EXISTS collection_meta (
                name        TEXT PRIMARY KEY,
                kind        TEXT NOT NULL DEFAULT 'project',  -- playbook|project|autolog|archive
                description TEXT NOT NULL DEFAULT '',
                updated_at  TEXT NOT NULL
            );

            -- A queued write may be semantically deduplicated after the caller
            -- receives its id. Aliases keep that public id resolvable and point
            -- it at the canonical memory instead of creating a phantom id.
            CREATE TABLE IF NOT EXISTS memory_aliases (
                alias_id TEXT PRIMARY KEY,
                canonical_id TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_memory_aliases_canonical
                ON memory_aliases(canonical_id);

            CREATE TABLE IF NOT EXISTS processing_jobs (
                id TEXT PRIMARY KEY,
                operation TEXT NOT NULL,
                target_id TEXT NOT NULL,
                state TEXT NOT NULL CHECK (state IN ('queued','running','succeeded','deduplicated','failed')),
                canonical_id TEXT,
                adapter TEXT NOT NULL DEFAULT 'core',
                error TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_processing_jobs_updated
                ON processing_jobs(updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_processing_jobs_state
                ON processing_jobs(state, updated_at DESC);

            -- SQLite is authoritative. Every chunk mutation queues the derived
            -- Tantivy/HNSW change in the same transaction.
            CREATE TABLE IF NOT EXISTS index_queue (
                chunk_id TEXT PRIMARY KEY,
                operation TEXT NOT NULL CHECK (operation IN ('upsert','delete')),
                generation INTEGER NOT NULL DEFAULT 1,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS vector_delta (chunk_id TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS index_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            -- A downgrade rebuilt the checkpoint but did not know this table.
            DELETE FROM vector_delta WHERE EXISTS (
                SELECT 1 FROM index_meta WHERE key='schema_version' AND value='1'
            );

            -- Recall history and its feedback table are gone. recall_events
            -- kept the redacted query text of every search for 90 days, which
            -- duplicated the transcript AutoLog that is already searchable.
            -- Dropping the table takes its indexes with it and removes the
            -- last copy of user query text memnest held on disk, so a rebuilt
            -- store and an upgraded one converge on the same schema.
            DROP TABLE IF EXISTS recall_events;
            DROP TABLE IF EXISTS recall_result_feedback;

            -- The facts, servers, and notes tables never had a production
            -- write path: no HTTP route, MCP tool, or CLI command inserted a
            -- row, so every store that exists carries them empty. Dropping
            -- them keeps a rebuilt store and an upgraded one on one schema.
            DROP TABLE IF EXISTS facts;
            DROP TABLE IF EXISTS servers;
            DROP TABLE IF EXISTS notes;
            "#,
        )?;
        migrate_legacy_schema(&conn)?;
        add_column_if_missing(
            &conn,
            "index_queue",
            "generation",
            "ALTER TABLE index_queue ADD COLUMN generation INTEGER NOT NULL DEFAULT 1;",
        )?;
        conn.execute_batch(
            r#"
            CREATE INDEX IF NOT EXISTS idx_chunks_type ON chunks(json_extract(metadata, '$.chunk_type'));
            CREATE INDEX IF NOT EXISTS idx_chunks_session ON chunks(json_extract(metadata, '$.session_id'));
            CREATE INDEX IF NOT EXISTS idx_chunks_cwd ON chunks(json_extract(metadata, '$.cwd'));
            "#,
        )?;

        // Seed well-known collection metadata. INSERT OR IGNORE preserves user edits.
        let now = chrono::Utc::now().to_rfc3339();
        for (name, kind, desc) in DEFAULT_COLLECTION_META {
            conn.execute(
                "INSERT OR IGNORE INTO collection_meta (name, kind, description, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![name, kind, desc, now],
            )?;
        }

        // Queued/running rows cannot be replayed because memory text is never
        // persisted in telemetry. Mark them failed on restart instead of
        // presenting stale work as active or pretending it completed.
        conn.execute(
            "UPDATE processing_jobs
             SET state = 'failed',
                 error = COALESCE(error, 'interrupted by service restart'),
                 updated_at = ?1
             WHERE state IN ('queued', 'running')",
            params![Utc::now().to_rfc3339()],
        )?;

        // Operational history is intentionally bounded. It holds safe status
        // metadata only, never queries, memory bodies, or secrets.
        conn.execute(
            "DELETE FROM processing_jobs WHERE datetime(updated_at) < datetime('now', '-90 days')",
            [],
        )?;

        Ok(Self { pool })
    }

    pub fn ensure_access_mode(&self, enabled: bool) -> Result<()> {
        let conn = self.pool.get()?;
        let required: Option<String> = conn
            .query_row(
                "SELECT value FROM index_meta WHERE key='access_policy_required'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if enabled {
            conn.execute("INSERT OR REPLACE INTO index_meta(key,value) VALUES ('access_policy_required','1')", [])?;
        } else {
            anyhow::ensure!(
                required.as_deref() != Some("1"),
                "this store requires MEMNEST_ACCESS_POLICY; removing it must not disable access control"
            );
        }
        Ok(())
    }

    pub fn append_access_event(
        &self,
        actor: &str,
        action: &str,
        outcome: &str,
        ids: &[String],
    ) -> Result<()> {
        let ids: Vec<String> = ids
            .iter()
            .take(50)
            .map(|id| {
                crate::redaction::redact_text(id)
                    .chars()
                    .take(256)
                    .collect()
            })
            .collect();
        let conn = self.pool.get()?;
        conn.execute(
            "INSERT INTO access_events(created_at,actor,action,outcome,target_ids) VALUES (?1,?2,?3,?4,?5)",
            params![Utc::now().to_rfc3339(), actor, action, outcome, serde_json::to_string(&ids)?],
        )?;
        if actor == UNAUTHENTICATED_ACTOR {
            // Anyone who can reach the port writes these rows, so keep only the newest.
            conn.execute(
                "DELETE FROM access_events WHERE actor = ?1 AND id <= \
                 (SELECT id FROM access_events WHERE actor = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
                params![UNAUTHENTICATED_ACTOR, MAX_UNAUTHENTICATED_EVENTS],
            )?;
        }
        Ok(())
    }

    pub fn unauthenticated_event_count(&self) -> Result<i64> {
        Ok(self.pool.get()?.query_row(
            "SELECT COUNT(*) FROM access_events WHERE actor = ?1",
            params![UNAUTHENTICATED_ACTOR],
            |row| row.get(0),
        )?)
    }

    pub fn access_events(&self, limit: usize) -> Result<Vec<serde_json::Value>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("SELECT id,created_at,actor,action,outcome,target_ids FROM access_events WHERE actor != ?2 ORDER BY id DESC LIMIT ?1")?;
        let rows = stmt.query_map(params![limit.min(200) as i64, UNAUTHENTICATED_ACTOR], |row| {
            let targets: String = row.get(5)?;
            Ok(serde_json::json!({"id":row.get::<_,i64>(0)?,"created_at":row.get::<_,String>(1)?,
                "actor":row.get::<_,String>(2)?,"action":row.get::<_,String>(3)?,"outcome":row.get::<_,String>(4)?,
                "target_ids":serde_json::from_str::<serde_json::Value>(&targets).unwrap_or(serde_json::Value::Null)}))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn register_workspace_scope(&self, workspace: &WorkspaceIdentity) -> Result<Vec<String>> {
        let conn = self.pool.get()?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO workspaces (id, display_name, legacy_project, first_seen_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(id) DO UPDATE SET
                 display_name = excluded.display_name,
                 legacy_project = excluded.legacy_project,
                 last_seen_at = excluded.last_seen_at",
            params![
                workspace.id,
                workspace.display_name,
                workspace.legacy_project,
                now
            ],
        )?;
        drop(conn);
        self.workspace_scope(workspace)
    }

    /// Read-only scope for a workspace: searches must not register rows, or any
    /// reader could make a real workspace's legacy alias ambiguous.
    pub fn workspace_scope(&self, workspace: &WorkspaceIdentity) -> Result<Vec<String>> {
        let conn = self.pool.get()?;
        let mut projects = vec![workspace.id.clone()];
        if let Some(legacy) = &workspace.legacy_project {
            let other_owners: i64 = conn.query_row(
                "SELECT COUNT(*) FROM workspaces WHERE legacy_project = ?1 AND id != ?2",
                params![legacy, workspace.id],
                |row| row.get(0),
            )?;
            if other_owners == 0 {
                projects.push(legacy.clone());
            }
        }
        projects.push("playbook".to_string());
        Ok(projects)
    }

    // ── Chunks ───────────────────────────────────────────────

    pub fn insert_chunk(&self, chunk: &MemoryChunk) -> Result<()> {
        self.store_chunk(chunk, false)?;
        Ok(())
    }

    /// Retry-safe event insertion. Existing (including hidden) rows and purged
    /// event IDs win over a replay, even if deletion happened during embedding.
    pub fn insert_transcript_if_absent(&self, chunk: &MemoryChunk) -> Result<bool> {
        anyhow::ensure!(is_transcript_id(&chunk.id), "invalid transcript id");
        self.store_chunk(chunk, true)
    }

    pub fn transcript_was_purged(&self, id: &str) -> Result<bool> {
        let conn = self.pool.get()?;
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM transcript_tombstones WHERE id = ?1)",
            params![id],
            |row| row.get(0),
        )?)
    }

    fn store_chunk(&self, chunk: &MemoryChunk, replay: bool) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let embedding_bytes = chunk
            .embedding
            .as_ref()
            .map(|embedding| encode_embedding(embedding))
            .unwrap_or_default();
        let meta = serde_json::to_string(&chunk.metadata)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let purged: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM transcript_tombstones WHERE id = ?1)",
            params![chunk.id],
            |row| row.get(0),
        )?;
        if replay {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM chunks WHERE id = ?1)",
                params![chunk.id],
                |row| row.get(0),
            )?;
            if purged || exists {
                return Ok(false);
            }
        }
        anyhow::ensure!(!purged, "transcript was permanently deleted");
        tx.execute(
            "INSERT OR REPLACE INTO chunks (id, project, document, embedding, metadata, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                chunk.id,
                chunk.project,
                chunk.document,
                embedding_bytes,
                meta,
                chunk.created_at.to_rfc3339(),
                chunk.updated_at.to_rfc3339(),
            ],
        )?;
        tx.execute(
            "INSERT INTO index_queue (chunk_id, operation, generation, updated_at)
             VALUES (?1, 'upsert', 1, ?2)
             ON CONFLICT(chunk_id) DO UPDATE SET
                 operation = excluded.operation,
                 generation = index_queue.generation + 1,
                 updated_at = excluded.updated_at",
            params![chunk.id, Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn insert_superseding_chunk(&self, chunk: &MemoryChunk, superseded_id: &str) -> Result<()> {
        anyhow::ensure!(
            chunk.id != superseded_id,
            "a memory cannot supersede itself"
        );
        let mut conn = self.pool.get()?;
        let embedding_bytes = chunk
            .embedding
            .as_ref()
            .map(|embedding| encode_embedding(embedding))
            .unwrap_or_default();
        let meta = serde_json::to_string(&chunk.metadata)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let purged: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM transcript_tombstones WHERE id = ?1)",
            params![chunk.id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(!purged, "transcript was permanently deleted");
        let previous_project: String = tx.query_row(
            "SELECT project FROM chunks WHERE id = ?1",
            params![superseded_id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            previous_project == chunk.project,
            "superseded memory must be active in the same project"
        );
        tx.execute(
            "UPDATE chunks SET project = '_superseded', updated_at = ?2,
                 metadata = json_set(metadata, '$.scope_project', ?3) WHERE id = ?1",
            params![superseded_id, Utc::now().to_rfc3339(), previous_project],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO chunks (id, project, document, embedding, metadata, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                chunk.id,
                chunk.project,
                chunk.document,
                embedding_bytes,
                meta,
                chunk.created_at.to_rfc3339(),
                chunk.updated_at.to_rfc3339(),
            ],
        )?;
        for id in [superseded_id, chunk.id.as_str()] {
            tx.execute(
                "INSERT INTO index_queue (chunk_id, operation, generation, updated_at)
                 VALUES (?1, 'upsert', 1, ?2)
                 ON CONFLICT(chunk_id) DO UPDATE SET
                     operation = excluded.operation,
                     generation = index_queue.generation + 1,
                     updated_at = excluded.updated_at",
                params![id, Utc::now().to_rfc3339()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_chunks_by_project(&self, project: &str, limit: usize) -> Result<Vec<MemoryChunk>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, project, document, embedding, metadata, created_at, updated_at
             FROM chunks WHERE project = ?1 ORDER BY created_at DESC LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![project, limit as i64])?;
        let mut chunks = Vec::new();
        while let Some(row) = rows.next()? {
            chunks.push(self.row_to_chunk(row)?);
        }
        Ok(chunks)
    }

    /// First lines only, so an exact card lookup need not read bodies or embeddings.
    pub(crate) fn project_headers(&self, project: &str) -> Result<Vec<(String, String, String)>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, substr(document, 1, instr(document || char(10), char(10)) - 1), updated_at
             FROM chunks WHERE project = ?1 AND COALESCE(json_extract(metadata, '$.sensitive'), 0) = 0
             ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([project], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Saved memories of one project marked as the user's rule or preference,
    /// newest first. Filtered in SQL so transcript rows cannot crowd them out.
    pub fn get_rule_chunks(&self, project: &str, limit: usize) -> Result<Vec<MemoryChunk>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, project, document, embedding, metadata, created_at, updated_at
             FROM chunks WHERE project = ?1
               AND json_extract(metadata, '$.chunk_type') = 'manual'
               AND (json_extract(metadata, '$.importance') = 'preference'
                    OR json_extract(metadata, '$.memory_kind') = 'rule')
             ORDER BY created_at DESC LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![project, limit as i64])?;
        let mut chunks = Vec::new();
        while let Some(row) = rows.next()? {
            chunks.push(self.row_to_chunk(row)?);
        }
        Ok(chunks)
    }

    /// Memories saved by hand or by the model (chunk type manual), in one SQL
    /// pass with a LIMIT, so transcript rows never have to be loaded. Never
    /// returns sensitive rows, the trash, superseded versions or task cards.
    /// `projects` of `None` means every project. Newest first by last save, or
    /// with `oldest_first` by the later of creation and last review, so a
    /// memory a person just confirmed goes to the back.
    pub fn list_saved_memories(
        &self,
        projects: Option<&[String]>,
        rules_only: bool,
        oldest_first: bool,
        limit: usize,
    ) -> Result<Vec<MemoryChunk>> {
        let hidden: Vec<&str> = INTERNAL_PROJECTS
            .iter()
            .chain(TASK_CARD_PROJECTS)
            .copied()
            .collect();
        let mut values: Vec<rusqlite::types::Value> = hidden
            .iter()
            .map(|p| rusqlite::types::Value::Text((*p).to_string()))
            .collect();
        let mut sql = format!(
            "SELECT id, project, document, embedding, metadata, created_at, updated_at
             FROM chunks
             WHERE json_extract(metadata, '$.chunk_type') = 'manual'
               AND COALESCE(json_extract(metadata, '$.sensitive'), 0) = 0
               AND project NOT IN ({})",
            vec!["?"; hidden.len()].join(",")
        );
        if let Some(projects) = projects {
            if projects.is_empty() {
                return Ok(Vec::new());
            }
            sql.push_str(&format!(
                " AND project IN ({})",
                vec!["?"; projects.len()].join(",")
            ));
            values.extend(
                projects
                    .iter()
                    .map(|p| rusqlite::types::Value::Text(p.clone())),
            );
        }
        if rules_only {
            sql.push_str(
                " AND (json_extract(metadata, '$.importance') = 'preference'
                       OR json_extract(metadata, '$.memory_kind') = 'rule')",
            );
        }
        sql.push_str(if oldest_first {
            " ORDER BY MAX(created_at, COALESCE(json_extract(metadata, '$.reviewed_at'), created_at)) ASC, id ASC LIMIT ?"
        } else {
            " ORDER BY updated_at DESC, id DESC LIMIT ?"
        });
        values.push((limit as i64).into());
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(values.iter()))?;
        let mut chunks = Vec::new();
        while let Some(row) = rows.next()? {
            chunks.push(self.row_to_chunk(row)?);
        }
        Ok(chunks)
    }

    /// Records that a person confirmed the memory still holds. Touches only
    /// this metadata key: not the text, the embedding, `updated_at` or the
    /// index queue.
    pub fn set_reviewed_at(&self, id: &str, reviewed_at: &str) -> Result<bool> {
        let conn = self.pool.get()?;
        let changed = conn.execute(
            "UPDATE chunks SET metadata = json_set(metadata, '$.reviewed_at', ?2) WHERE id = ?1",
            params![id, reviewed_at],
        )?;
        Ok(changed > 0)
    }

    /// Apply metadata constraints once, before either retriever takes its top hits.
    pub(crate) fn search_pool(
        &self,
        filter: SearchFilter<'_>,
        query: Option<&[f32]>,
        limit: usize,
    ) -> Result<SearchPool> {
        let columns = if filter.recent_match.is_some() {
            "id, embedding, updated_at, document"
        } else {
            "id, embedding"
        };
        let mut sql = format!("SELECT {columns} FROM chunks WHERE {VISIBLE_CHUNKS_SQL}");
        let mut args = Vec::new();
        if let Some(projects) = filter.projects {
            if projects.is_empty() {
                return Ok(SearchPool::default());
            }
            sql.push_str(&format!(
                " AND project IN ({})",
                vec!["?"; projects.len()].join(",")
            ));
            args.extend(projects.iter().map(String::as_str));
        }
        if filter.durable_only {
            sql.push_str(
                " AND json_extract(metadata, '$.chunk_type') IN ('manual', 'consolidated')",
            );
        }
        if let Some(category) = filter.category {
            sql.push_str(" AND COALESCE(json_extract(metadata, '$.category'), 'general') = ?");
            args.push(category);
        }
        if filter.exclude_reserved {
            sql.push_str(" AND project NOT IN ('root', 'default', 'global')");
        }
        if filter.exclude_cards {
            sql.push_str(" AND project NOT IN ('task-cards', 'task-cards-done')");
        }
        sql.push_str(" AND COALESCE(json_extract(metadata, '$.sensitive'), 0) = 0");
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(args))?;
        let mut pool = SearchPool::default();
        let mut recent = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let mut semantic = false;
            if let Some(query) = query
                && let Some(bytes) = row.get_ref(1)?.as_blob_or_null()?
                && let Some(vector) = decode_embedding(bytes)?
                && let Some(distance) = crate::similarity::distance(query, &vector)
            {
                semantic = filter
                    .semantic_cutoff
                    .is_some_and(|cutoff| distance <= cutoff);
                pool.vectors.push((id.clone(), distance));
            }
            if let Some(matches) = filter.recent_match {
                let word_hit = matches(row.get_ref(3)?.as_str()?);
                if word_hit || semantic {
                    recent.push((row.get::<_, String>(2)?, id, word_hit));
                }
            } else {
                pool.ids.push(id);
            }
        }
        crate::similarity::keep_nearest(&mut pool.vectors, limit);
        if filter.recent_match.is_some() {
            // Keep all possible word matches and the newest semantic fallbacks.
            // Sorting just timestamps and IDs avoids sorting the embedding blobs.
            recent.sort_unstable_by(|a, b| b.cmp(a));
            let mut fallbacks = 0;
            for (_, id, word_hit) in recent {
                if !word_hit {
                    fallbacks += 1;
                    if fallbacks > limit {
                        continue;
                    }
                }
                pool.ids.push(id);
            }
        }
        Ok(pool)
    }

    /// Exact nearest chunks to `query` by cosine distance, closest first. Reads ids
    /// and embeddings only: loading whole records made a search in a large
    /// workspace take over a second.
    pub fn nearest_chunks(
        &self,
        projects: &[String],
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(String, f32)>> {
        if projects.is_empty() || limit == 0 || query.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.pool.get()?;
        let sql = format!(
            "SELECT id, embedding FROM chunks WHERE project IN ({})",
            vec!["?"; projects.len()].join(",")
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(projects.iter()))?;
        let mut nearest: Vec<(String, f32)> = Vec::new();
        while let Some(row) = rows.next()? {
            let Some(bytes) = row.get_ref(1)?.as_blob_or_null()? else {
                continue;
            };
            if let Some(vector) = decode_embedding(bytes)?
                && let Some(distance) = crate::similarity::distance(query, &vector)
            {
                nearest.push((row.get(0)?, distance));
            }
        }
        crate::similarity::keep_nearest(&mut nearest, limit);
        Ok(nearest)
    }

    /// Whether `projects` hold at least `rows` memories. Counts index entries only.
    pub(crate) fn has_rows(&self, projects: &[String], rows: usize) -> Result<bool> {
        let conn = self.pool.get()?;
        let sql = format!(
            "SELECT COUNT(*) FROM (SELECT 1 FROM chunks WHERE project IN ({}) LIMIT {rows})",
            vec!["?"; projects.len()].join(",")
        );
        let found: i64 = conn.query_row(&sql, params_from_iter(projects), |row| row.get(0))?;
        Ok(found as usize >= rows)
    }

    /// Those of `ids` that are stored in one of `projects`.
    pub(crate) fn ids_in_projects(
        &self,
        ids: &[&str],
        projects: &[String],
    ) -> Result<HashSet<String>> {
        let conn = self.pool.get()?;
        // `+` keeps SQLite on the few ids instead of the whole project.
        let sql = format!(
            "SELECT id FROM chunks WHERE id IN ({}) AND +project IN ({})",
            vec!["?"; ids.len()].join(","),
            vec!["?"; projects.len()].join(",")
        );
        let mut stmt = conn.prepare(&sql)?;
        let args = ids
            .iter()
            .copied()
            .chain(projects.iter().map(String::as_str));
        let found = stmt.query_map(params_from_iter(args), |row| row.get(0))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get_all_chunks(&self, limit: usize) -> Result<Vec<MemoryChunk>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, project, document, embedding, metadata, created_at, updated_at
             FROM chunks ORDER BY created_at DESC LIMIT ?1",
        )?;
        let mut rows = stmt.query(params![limit as i64])?;
        let mut chunks = Vec::new();
        while let Some(row) = rows.next()? {
            chunks.push(self.row_to_chunk(row)?);
        }
        Ok(chunks)
    }

    pub fn get_all_chunks_unbounded(&self) -> Result<Vec<MemoryChunk>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, project, document, embedding, metadata, created_at, updated_at
             FROM chunks ORDER BY created_at DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut chunks = Vec::new();
        while let Some(row) = rows.next()? {
            chunks.push(self.row_to_chunk(row)?);
        }
        Ok(chunks)
    }

    pub fn pending_index_ops(&self) -> Result<Vec<(String, String, i64)>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT chunk_id, operation, generation
             FROM index_queue ORDER BY updated_at, chunk_id",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn index_rebuild_required(&self) -> Result<bool> {
        let conn = self.pool.get()?;
        let version: Option<String> = conn
            .query_row(
                "SELECT value FROM index_meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        // A valid checkpoint plus its two replay journals is recoverable.
        Ok(!matches!(version.as_deref(), Some("1" | "1+vector-delta")))
    }

    pub fn begin_index_rebuild(&self) -> Result<()> {
        // A crash between the two index swaps must retry even a forced rebuild.
        self.pool
            .get()?
            .execute("DELETE FROM index_meta WHERE key = 'schema_version'", [])?;
        Ok(())
    }

    pub fn complete_index_ops(&self, completed: &[(String, i64)]) -> Result<()> {
        if completed.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        // The checkpoint plus these IDs and the authoritative SQLite rows
        // recover the vector index. Older binaries rebuild on this marker.
        tx.execute("INSERT OR REPLACE INTO index_meta (key,value) VALUES ('schema_version','1+vector-delta')", [])?;
        for (id, generation) in completed {
            tx.execute("INSERT OR IGNORE INTO vector_delta VALUES (?1)", [id])?;
            tx.execute(
                "DELETE FROM index_queue WHERE chunk_id = ?1 AND generation = ?2",
                params![id, generation],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn vector_delta_ids(&self) -> Result<Vec<String>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("SELECT chunk_id FROM vector_delta ORDER BY chunk_id")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn finish_vector_checkpoint(&self) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM vector_delta", [])?;
        tx.execute(
            "INSERT OR REPLACE INTO index_meta (key,value) VALUES ('schema_version','1')",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn complete_index_rebuild(&self) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM index_queue", [])?;
        tx.execute("DELETE FROM vector_delta", [])?;
        tx.execute(
            "INSERT OR REPLACE INTO index_meta (key, value) VALUES ('schema_version', '1')",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Per-collection aggregates. Internal buckets (`_trash`, `_superseded`)
    /// are excluded, so every dashboard/stats surface built on this is
    /// automatically free of soft-deleted rows.
    pub fn collection_stats(&self, limit: usize) -> Result<Vec<CollectionStat>> {
        let conn = self.pool.get()?;
        // Aggregate per-project counts + chunk_type breakdown in a single pass.
        // LEFT JOIN to collection_meta so collections without an explicit meta row
        // still show up (kind defaults to inferred value below).
        let mut stmt = conn.prepare(&format!(
            "SELECT
                c.project                                                        AS name,
                COUNT(*)                                                         AS chunk_count,
                SUM(CASE WHEN json_extract(c.metadata, '$.chunk_type') = 'manual'   THEN 1 ELSE 0 END) AS manual_count,
                SUM(CASE WHEN json_extract(c.metadata, '$.chunk_type') = 'auto_log' THEN 1 ELSE 0 END) AS autolog_count,
                COALESCE(m.kind,        '')                                      AS kind,
                COALESCE(m.description, '')                                      AS description,
                COALESCE(SUM(LENGTH(c.document)), 0)                             AS text_bytes
             FROM chunks c
             LEFT JOIN collection_meta m ON m.name = c.project
             WHERE c.{VISIBLE_CHUNKS_SQL}
             GROUP BY c.project
             ORDER BY chunk_count DESC, c.project ASC
             LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            let name: String = row.get(0)?;
            let chunk_count = row.get::<_, i64>(1)? as usize;
            let manual_count = row.get::<_, Option<i64>>(2)?.unwrap_or(0) as usize;
            let autolog_count = row.get::<_, Option<i64>>(3)?.unwrap_or(0) as usize;
            let stored_kind: String = row.get(4)?;
            let description: String = row.get(5)?;
            let text_bytes = row.get::<_, i64>(6)? as u64;
            let kind = if !stored_kind.is_empty() {
                stored_kind
            } else {
                infer_collection_kind(&name)
            };
            Ok(CollectionStat {
                name,
                chunk_count,
                manual_count,
                autolog_count,
                kind,
                description,
                text_bytes,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.into())
    }

    /// Age bucket counts for the 'root' project (chunks older than 30/90/180 days).
    /// Cutoff strings are RFC3339-formatted UTC timestamps passed from the caller.
    pub fn age_buckets_root(
        &self,
        cut30: &str,
        cut90: &str,
        cut180: &str,
    ) -> Result<(u64, u64, u64)> {
        let conn = self.pool.get()?;
        let over_30d: u64 = conn.query_row(
            "SELECT COUNT(*) FROM chunks WHERE project = 'root' AND created_at < ?1",
            params![cut30],
            |row| row.get::<_, i64>(0),
        )? as u64;
        let over_90d: u64 = conn.query_row(
            "SELECT COUNT(*) FROM chunks WHERE project = 'root' AND created_at < ?1",
            params![cut90],
            |row| row.get::<_, i64>(0),
        )? as u64;
        let over_180d: u64 = conn.query_row(
            "SELECT COUNT(*) FROM chunks WHERE project = 'root' AND created_at < ?1",
            params![cut180],
            |row| row.get::<_, i64>(0),
        )? as u64;
        Ok((over_30d, over_90d, over_180d))
    }

    pub fn canonical_chunk_id(&self, id: &str) -> Result<String> {
        let conn = self.pool.get()?;
        Ok(conn
            .prepare_cached("SELECT canonical_id FROM memory_aliases WHERE alias_id = ?1")?
            .query_row(params![id], |row| row.get(0))
            .optional()?
            .unwrap_or_else(|| id.to_string()))
    }

    pub fn get_chunk(&self, id: &str) -> Result<Option<MemoryChunk>> {
        let canonical_id = self.canonical_chunk_id(id)?;
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, project, document, embedding, metadata, created_at, updated_at
             FROM chunks WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![canonical_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(self.row_to_chunk(row)?))
        } else {
            Ok(None)
        }
    }

    /// Bounded adjacent captures, never a cross-session or internal-bucket expansion.
    pub fn transcript_neighbors(
        &self,
        anchor: &MemoryChunk,
        count: usize,
        before: bool,
    ) -> Result<Vec<MemoryChunk>> {
        if count == 0
            || crate::models::is_internal_project(&anchor.project)
            || anchor.metadata.session_id.trim().is_empty()
            || !anchor
                .metadata
                .source
                .as_deref()
                .is_some_and(|s| s.ends_with(".transcript"))
        {
            return Ok(Vec::new());
        }
        let conn = self.pool.get()?;
        let (comparison, order) = if before { ("<", "DESC") } else { (">", "ASC") };
        let sql = format!(
            "SELECT id, project, document, X'', metadata, created_at, updated_at
            FROM chunks INDEXED BY idx_chunks_session WHERE project = ?1
            AND json_extract(metadata, '$.session_id') = ?2
            AND json_extract(metadata, '$.source') = ?3
            AND json_extract(metadata, '$.cwd') IS ?4
            AND (created_at, id) {comparison} (SELECT created_at, id FROM chunks WHERE id = ?5)
            ORDER BY created_at {order}, id {order} LIMIT ?6"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params![
            anchor.project,
            anchor.metadata.session_id,
            anchor.metadata.source,
            anchor.metadata.cwd,
            anchor.id,
            count.min(5) as i64
        ])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(self.row_to_chunk(row)?);
        }
        if before {
            result.reverse();
        }
        Ok(result)
    }

    /// The transcript sessions the given memories were captured in (saved
    /// memories have none), each with the stored `created_at` of that memory.
    /// Reads metadata fields only, never documents or embeddings.
    pub fn transcript_sessions_of(
        &self,
        ids: &[String],
    ) -> Result<Vec<(TranscriptSession, String)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.pool.get()?;
        let placeholders = std::iter::repeat_n("?", ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT project, json_extract(metadata, '$.session_id'),
                json_extract(metadata, '$.source'), json_extract(metadata, '$.cwd'), created_at
             FROM chunks WHERE id IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(ids.iter()))?;
        let mut sessions = Vec::new();
        while let Some(row) = rows.next()? {
            let project: String = row.get(0)?;
            let session_id: Option<String> = row.get(1)?;
            let source: Option<String> = row.get(2)?;
            let cwd: Option<String> = row.get(3)?;
            if let Some(session) = TranscriptSession::new(
                &project,
                session_id.as_deref().unwrap_or(""),
                source.as_deref(),
                cwd.as_deref(),
            ) {
                sessions.push((session, row.get(4)?));
            }
        }
        Ok(sessions)
    }

    /// Ids of one transcript session's turns created from `first` to `last`,
    /// oldest first (the order `transcript_neighbors` walks). Ids only.
    pub fn transcript_session_turn_ids(
        &self,
        session: &TranscriptSession,
        first: &str,
        last: &str,
    ) -> Result<Vec<String>> {
        let conn = self.pool.get()?;
        // Name the index. A store without `ANALYZE` statistics, which is every new
        // one, otherwise reads all turns of the folder for each session.
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM chunks INDEXED BY idx_chunks_session WHERE project = ?1
            AND json_extract(metadata, '$.session_id') = ?2
            AND created_at BETWEEN ?5 AND ?6
            AND json_extract(metadata, '$.source') = ?3
            AND json_extract(metadata, '$.cwd') IS ?4
            ORDER BY created_at ASC, id ASC",
        )?;
        let ids = stmt
            .query_map(
                params![
                    session.project,
                    session.session_id,
                    session.source,
                    session.cwd,
                    first,
                    last
                ],
                |row| row.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    }

    // Aliases written by the former near-duplicate folding still resolve; nothing writes new ones.
    #[cfg(test)]
    pub fn insert_memory_alias(&self, alias_id: &str, canonical_id: &str) -> Result<()> {
        let conn = self.pool.get()?;
        conn.execute(
            "INSERT OR REPLACE INTO memory_aliases (alias_id, canonical_id, created_at)
             VALUES (?1, ?2, ?3)",
            params![alias_id, canonical_id, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn delete_chunk(&self, id: &str) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let canonical_id: String = tx
            .query_row(
                "SELECT canonical_id FROM memory_aliases WHERE alias_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_else(|| id.to_string());
        let affected = Self::delete_canonical(&tx, &canonical_id)?;
        tx.commit()?;
        Ok(affected)
    }

    pub(crate) fn expired_trash_ids(&self, cutoff: &str) -> Result<Vec<String>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id FROM chunks WHERE project='_trash'
            AND julianday(json_extract(metadata,'$.trashed_at')) < julianday(?1)",
        )?;
        Ok(stmt
            .query_map([cutoff], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn delete_expired_trash(
        &self,
        id: &str,
        cutoff: &str,
        archive: impl FnOnce(&MemoryChunk),
    ) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut stmt = tx.prepare(
                "SELECT id,project,document,embedding,metadata,created_at,updated_at
                FROM chunks WHERE id=?1 AND project='_trash'
                AND julianday(json_extract(metadata,'$.trashed_at')) < julianday(?2)",
            )?;
            let mut rows = stmt.query([id, cutoff])?;
            let Some(row) = rows.next()? else {
                return Ok(false);
            };
            let chunk = self.row_to_chunk(row)?;
            // SQLite also accepts date-only and numeric dates. Never widen
            // the prior RFC 3339 retention policy for destructive operations.
            let cutoff = chrono::DateTime::parse_from_rfc3339(cutoff)?;
            if chunk
                .metadata
                .trashed_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .is_none_or(|at| at >= cutoff)
            {
                return Ok(false);
            }
            archive(&chunk);
        }
        let removed = Self::delete_canonical(&tx, id)?;
        tx.commit()?;
        Ok(removed)
    }

    fn delete_canonical(tx: &rusqlite::Transaction<'_>, canonical_id: &str) -> Result<bool> {
        tx.execute(
            "DELETE FROM memory_aliases WHERE alias_id = ?1 OR canonical_id = ?1",
            params![canonical_id],
        )?;
        let affected = tx.execute("DELETE FROM chunks WHERE id = ?1", params![canonical_id])?;
        if affected > 0 {
            // The deterministic ID remains recognizable even after metadata
            // edits. Manual UUID IDs never receive replay tombstones.
            if is_transcript_id(canonical_id) {
                tx.execute(
                    "INSERT OR IGNORE INTO transcript_tombstones (id) VALUES (?1)",
                    params![canonical_id],
                )?;
            }
            tx.execute(
                "INSERT INTO index_queue (chunk_id, operation, generation, updated_at)
                 VALUES (?1, 'delete', 1, ?2)
                 ON CONFLICT(chunk_id) DO UPDATE SET
                     operation = excluded.operation,
                     generation = index_queue.generation + 1,
                     updated_at = excluded.updated_at",
                params![canonical_id, Utc::now().to_rfc3339()],
            )?;
        }
        Ok(affected > 0)
    }

    /// Move a chunk to `_trash`: sets `project = "_trash"`, records
    /// `original_project` and `trashed_at` in metadata, and upserts via
    /// INSERT OR REPLACE. Returns false if the chunk is not found or is
    /// already in `_trash`.
    pub fn trash_chunk(&self, id: &str, trashed_at: &str) -> Result<bool> {
        let Some(mut chunk) = self.get_chunk(id)? else {
            return Ok(false);
        };
        if chunk.project == "_trash" {
            return Ok(false);
        }
        if !is_internal_project(&chunk.project) {
            chunk.metadata.scope_project = Some(chunk.project.clone());
        }
        let original = std::mem::take(&mut chunk.project);
        chunk.project = "_trash".to_string();
        chunk.metadata.original_project = Some(original);
        chunk.metadata.trashed_at = Some(trashed_at.to_string());
        chunk.updated_at = Utc::now();
        self.insert_chunk(&chunk)?;
        Ok(true)
    }

    /// Restore a chunk from `_trash` back to its `original_project`.
    /// Clears `original_project` and `trashed_at` from metadata.
    /// Returns `None` if the chunk is not found or is not in `_trash`.
    pub fn restore_chunk(&self, id: &str) -> Result<Option<MemoryChunk>> {
        let Some(mut chunk) = self.get_chunk(id)? else {
            return Ok(None);
        };
        if chunk.project != "_trash" {
            return Ok(None);
        }
        let original = chunk
            .metadata
            .original_project
            .take()
            .unwrap_or_else(|| "default".to_string());
        chunk.metadata.trashed_at = None;
        chunk.project = original;
        chunk.updated_at = Utc::now();
        self.insert_chunk(&chunk)?;
        Ok(Some(chunk))
    }

    /// Returns the id of any existing chunk whose `document` exactly matches
    /// (after trimming) within the same project. Used by `memory_remember` to skip
    /// trivial duplicates without re-running the embedding model.
    pub fn find_exact_duplicate(&self, project: &str, document: &str) -> Result<Option<String>> {
        let conn = self.pool.get()?;
        let result = conn
            .query_row(
                "SELECT id FROM chunks WHERE project = ?1 AND document = ?2 LIMIT 1",
                params![project, document.trim()],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(result)
    }

    /// Increment access_count on a chunk and refresh updated_at. Used when a
    /// duplicate insert is suppressed but we still want to mark the existing
    /// chunk as recently relevant (boosts recency, signals it survived dedup).
    pub fn touch_chunk(&self, id: &str) -> Result<()> {
        let conn = self.pool.get()?;
        let now = Utc::now().to_rfc3339();
        // metadata is JSON — increment access_count inline so we don't need to
        // round-trip a full Metadata decode/encode for the hot dedup path.
        conn.execute(
            "UPDATE chunks
             SET metadata = json_set(metadata, '$.access_count',
                 COALESCE(json_extract(metadata, '$.access_count'), 0) + 1),
                 updated_at = ?2
             WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    /// Count of user-visible chunks. Soft-deleted (`_trash`) and superseded
    /// rows are never part of the total a user is shown.
    pub fn chunk_count(&self) -> Result<usize> {
        let conn = self.pool.get()?;
        let count: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM chunks WHERE {VISIBLE_CHUNKS_SQL}"),
            [],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn chunk_count_by_project(&self, project: &str) -> Result<usize> {
        let conn = self.pool.get()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM chunks WHERE project = ?1",
            params![project],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    fn row_to_chunk(&self, row: &rusqlite::Row) -> Result<MemoryChunk> {
        let embedding_bytes: Vec<u8> = row.get(3)?;
        let embedding = decode_embedding(&embedding_bytes)?;
        let meta: String = row.get(4)?;
        let metadata = serde_json::from_str(&meta)?;
        Ok(MemoryChunk {
            id: row.get(0)?,
            project: row.get(1)?,
            document: row.get(2)?,
            embedding,
            metadata,
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
        })
    }

    // ── Secrets (encrypted) ──────────────────────────────────

    /// Every ciphertext the vault key must be able to open. The `servers`
    /// table used to contribute `server:{name}` rows here, but nothing ever
    /// wrote one, so the vault is exactly the `secrets` table now.
    pub(crate) fn encrypted_vault_values(&self) -> Result<Vec<(String, String)>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("SELECT key, value FROM secrets ORDER BY key")?;
        let rows = stmt.query_map([], |row| {
            let key: String = row.get(0)?;
            let value: String = row.get(1)?;
            Ok((format!("secret:{key}"), value))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn insert_secret(&self, secret: &Secret) -> Result<()> {
        let encrypted =
            crate::crypto::encrypt_bound(&format!("secret:{}", secret.key), &secret.value)?;
        let conn = self.pool.get()?;
        conn.execute(
            "INSERT OR REPLACE INTO secrets (key, kind, value, note, updated)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                secret.key,
                secret.kind,
                encrypted,
                secret.note,
                secret.updated.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_secret(&self, key: &str) -> Result<Option<Secret>> {
        let conn = self.pool.get()?;
        let mut stmt =
            conn.prepare("SELECT key, kind, value, note, updated FROM secrets WHERE key = ?1")?;
        let result: Option<(
            String,
            String,
            String,
            String,
            chrono::DateTime<chrono::Utc>,
        )> = stmt
            .query_row(params![key], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .optional()?;
        result
            .map(|(key, kind, encrypted, note, updated)| {
                let value = crate::crypto::decrypt_bound(&format!("secret:{key}"), &encrypted)?;
                Ok(Secret {
                    key,
                    kind,
                    value,
                    note,
                    updated,
                })
            })
            .transpose()
    }

    /// Returns secret metadata (key/kind/note/updated) WITHOUT decrypting the value.
    /// Use this for listing — never include `value` in list views.
    pub fn list_secret_meta(&self) -> Result<Vec<Secret>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("SELECT key, kind, note, updated FROM secrets ORDER BY key")?;
        let mut rows = stmt.query([])?;
        let mut secrets = Vec::new();
        while let Some(row) = rows.next()? {
            secrets.push(Secret {
                key: row.get(0)?,
                kind: row.get(1)?,
                value: String::new(), // never expose ciphertext or plaintext in list
                note: row.get(2)?,
                updated: row.get(3)?,
            });
        }
        Ok(secrets)
    }

    pub fn delete_secret(&self, key: &str) -> Result<bool> {
        let conn = self.pool.get()?;
        let affected = conn.execute("DELETE FROM secrets WHERE key = ?1", params![key])?;
        Ok(affected > 0)
    }

    // ── Operational observability ────────────────────────────

    pub fn upsert_processing_job(&self, job: &ProcessingJob) -> Result<()> {
        let conn = self.pool.get()?;
        conn.execute(
            "INSERT INTO processing_jobs
             (id, operation, target_id, state, canonical_id, adapter, error, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               state = excluded.state,
               canonical_id = excluded.canonical_id,
               adapter = excluded.adapter,
               error = excluded.error,
               updated_at = excluded.updated_at",
            params![
                job.id,
                job.operation,
                job.target_id,
                job.state,
                job.canonical_id,
                job.adapter,
                job.error,
                job.created_at.to_rfc3339(),
                job.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Job counts come from storage; search latency comes from process-memory
    /// counters, because no per-search row is written to disk any more.
    pub fn operations_summary(&self) -> Result<OperationsSummary> {
        let conn = self.pool.get()?;
        let latency = crate::search_metrics::snapshot();
        let count_state = |state: &str| -> Result<usize> {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM processing_jobs WHERE state = ?1",
                params![state],
                |row| row.get::<_, i64>(0),
            )? as usize)
        };
        Ok(OperationsSummary {
            searches_since_start: latency.searches as usize,
            average_search_ms: latency.average_ms,
            max_search_ms: latency.max_ms,
            queued_jobs: count_state("queued")?,
            running_jobs: count_state("running")?,
            failed_jobs: count_state("failed")?,
        })
    }
}

fn encode_embedding(vector: &[f32]) -> Vec<u8> {
    if std::env::var("MEMNEST_EMBED_STORAGE").as_deref() == Ok("f32") {
        let mut bytes = Vec::with_capacity(vector.len() * 4);
        for value in vector {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        return bytes;
    }

    let mut bytes = Vec::with_capacity(4 + vector.len() * 2);
    bytes.extend_from_slice(b"F16\0");
    for value in vector {
        bytes.extend_from_slice(&f16::from_f32(*value).to_bits().to_le_bytes());
    }
    bytes
}

fn decode_embedding(bytes: &[u8]) -> Result<Option<Vec<f32>>> {
    if bytes.is_empty() {
        return Ok(None);
    }

    if bytes.starts_with(b"F16\0") {
        let payload = &bytes[4..];
        let half: Vec<f16> = payload
            .chunks_exact(2)
            .map(|pair| f16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        // Converts eight values per instruction where the CPU can.
        return Ok(Some(half.to_f32_vec()));
    }

    let mut vector = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        vector.push(f32::from_le_bytes(chunk.try_into()?));
    }
    Ok(Some(vector))
}

fn migrate_legacy_schema(conn: &Connection) -> Result<()> {
    add_column_if_missing(
        conn,
        "chunks",
        "embedding",
        "ALTER TABLE chunks ADD COLUMN embedding BLOB",
    )?;
    add_column_if_missing(
        conn,
        "chunks",
        "metadata",
        "ALTER TABLE chunks ADD COLUMN metadata TEXT NOT NULL DEFAULT '{}'",
    )?;
    Ok(())
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    alter_sql: &str,
) -> Result<()> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let existing: String = row.get(1)?;
        if existing == column {
            return Ok(());
        }
    }
    conn.execute_batch(alter_sql)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn sample_chunk(project: &str, document: &str, importance: Importance) -> MemoryChunk {
        let now = Utc::now();
        MemoryChunk {
            id: Uuid::new_v4().to_string(),
            project: project.to_string(),
            document: document.to_string(),
            embedding: None,
            metadata: Metadata {
                importance,
                ..Default::default()
            },
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn every_pooled_connection_gets_the_settings() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let db = Database::new(temp.path()).await?;
        let held = [db.pool.get()?, db.pool.get()?, db.pool.get()?];
        for conn in &held {
            let read = |name: &str| conn.pragma_query_value(None, name, |row| row.get::<_, i64>(0));
            assert!(read("mmap_size")? > 0);
            assert_eq!(read("temp_store")?, 2, "MEMORY");
            assert_eq!(read("synchronous")?, 2, "FULL");
        }
        Ok(())
    }

    #[tokio::test]
    async fn nearest_chunks_skips_unusable_vectors_and_other_projects() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Database::new(dir.path()).await?;
        let mut hit = sample_chunk("p", "in scope", Importance::Log);
        hit.embedding = Some(vec![0.8, 0.6]);
        db.insert_chunk(&hit)?;
        for (project, embedding) in [
            ("elsewhere", Some(vec![1.0, 0.0])),
            ("p", None),
            ("p", Some(vec![1.0])),
            ("p", Some(vec![0.0, 0.0])),
        ] {
            let mut chunk = sample_chunk(project, "not a match", Importance::Log);
            chunk.embedding = embedding;
            db.insert_chunk(&chunk)?;
        }
        let projects = ["p".to_string()];
        let result = db.nearest_chunks(&projects, &[1.0, 0.0], 10)?;
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].0, hit.id);
        assert!((result[0].1 - 0.2).abs() < 0.001);
        assert!(db.nearest_chunks(&projects, &[0.0, 0.0], 10)?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn transcript_tombstone_is_atomic_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let mut chunk = sample_chunk("replay", "external transcript text", Importance::Log);
        chunk.id = "transcript_0123456789abcdef0123456789abcdef".into();
        assert!(db.insert_transcript_if_absent(&chunk).unwrap());
        db.trash_chunk(&chunk.id, &Utc::now().to_rfc3339()).unwrap();
        assert!(!db.insert_transcript_if_absent(&chunk).unwrap());
        assert_eq!(db.get_chunk(&chunk.id).unwrap().unwrap().project, "_trash");
        assert!(db.restore_chunk(&chunk.id).unwrap().is_some());
        let conn = db.pool.get().unwrap();
        conn.execute_batch("CREATE TRIGGER fail_tombstone BEFORE INSERT ON transcript_tombstones BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
        assert!(db.delete_chunk(&chunk.id).is_err());
        assert!(db.get_chunk(&chunk.id).unwrap().is_some());
        assert!(!db.transcript_was_purged(&chunk.id).unwrap());
        conn.execute_batch("DROP TRIGGER fail_tombstone;").unwrap();
        assert!(db.delete_chunk(&chunk.id).unwrap());
        drop(conn);
        drop(db);
        let db = Database::new(dir.path()).await.unwrap();
        assert!(db.transcript_was_purged(&chunk.id).unwrap());
        assert!(!db.insert_transcript_if_absent(&chunk).unwrap());
        // A stale update may not recreate a hard-deleted event either.
        assert!(db.insert_chunk(&chunk).is_err());
        assert!(db.get_chunk(&chunk.id).unwrap().is_none());
        let manual = sample_chunk("replay", "external transcript text", Importance::Knowledge);
        db.insert_chunk(&manual).unwrap();
        db.delete_chunk(&manual.id).unwrap();
        assert!(!db.transcript_was_purged(&manual.id).unwrap());
        db.insert_chunk(&manual).unwrap();
    }

    #[tokio::test]
    async fn transcript_replay_racing_delete_cannot_resurrect() {
        let dir = tempfile::tempdir().unwrap();
        let db = std::sync::Arc::new(Database::new(dir.path()).await.unwrap());
        for n in 0..10 {
            let mut chunk = sample_chunk("race", "captured event", Importance::Log);
            chunk.id = format!("transcript_{n:032x}");
            db.insert_transcript_if_absent(&chunk).unwrap();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let replay_db = db.clone();
            let replay_barrier = barrier.clone();
            let replay_chunk = chunk.clone();
            let replay = std::thread::spawn(move || {
                replay_barrier.wait();
                assert!(
                    !replay_db
                        .insert_transcript_if_absent(&replay_chunk)
                        .unwrap()
                );
            });
            barrier.wait();
            assert!(db.delete_chunk(&chunk.id).unwrap());
            replay.join().unwrap();
            assert!(db.get_chunk(&chunk.id).unwrap().is_none());
            assert!(db.transcript_was_purged(&chunk.id).unwrap());
        }
    }

    #[tokio::test]
    async fn superseding_insert_hides_old_truth_and_queues_both_indexes() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let old = sample_chunk("service", "port is 8320", Importance::Knowledge);
        let mut new = sample_chunk("service", "port is 9440", Importance::Knowledge);
        new.metadata.supersedes = Some(old.id.clone());
        db.insert_chunk(&old).unwrap();
        db.complete_index_ops(&[(old.id.clone(), 1)]).unwrap();

        db.insert_superseding_chunk(&new, &old.id).unwrap();
        assert_eq!(
            db.get_chunk(&old.id).unwrap().unwrap().project,
            "_superseded"
        );
        assert_eq!(db.get_chunk(&new.id).unwrap().unwrap().project, "service");
        assert_eq!(
            db.pending_index_ops().unwrap(),
            vec![
                (old.id.clone(), "upsert".to_string(), 1),
                (new.id.clone(), "upsert".to_string(), 1),
            ]
        );

        let cross_project = sample_chunk("other", "bad replacement", Importance::Knowledge);
        assert!(
            db.insert_superseding_chunk(&cross_project, &new.id)
                .is_err()
        );
        assert!(db.get_chunk(&cross_project.id).unwrap().is_none());
        assert_eq!(db.get_chunk(&new.id).unwrap().unwrap().project, "service");
    }

    #[tokio::test]
    async fn chunk_mutations_queue_derived_index_work_transactionally() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        assert!(db.index_rebuild_required().unwrap());
        db.complete_index_rebuild().unwrap();
        let mut chunk = sample_chunk("project", "queued index work", Importance::Knowledge);
        let id = chunk.id.clone();

        db.insert_chunk(&chunk).unwrap();
        assert!(!db.index_rebuild_required().unwrap());
        let first = db.pending_index_ops().unwrap();
        assert_eq!(first, vec![(id.clone(), "upsert".to_string(), 1)]);

        chunk.document = "newer queued index work".to_string();
        db.insert_chunk(&chunk).unwrap();
        db.complete_index_ops(&[(id.clone(), 1)]).unwrap();
        assert_eq!(
            db.pending_index_ops().unwrap(),
            vec![(id.clone(), "upsert".to_string(), 2)]
        );
        db.complete_index_ops(&[(id.clone(), 2)]).unwrap();
        assert!(db.pending_index_ops().unwrap().is_empty());
        assert!(!db.index_rebuild_required().unwrap());
        db.begin_index_rebuild().unwrap();
        assert!(db.index_rebuild_required().unwrap());
        db.complete_index_rebuild().unwrap();
        assert!(!db.index_rebuild_required().unwrap());

        assert!(db.delete_chunk(&id).unwrap());
        assert!(!db.index_rebuild_required().unwrap());
        assert_eq!(
            db.pending_index_ops().unwrap(),
            vec![(id, "delete".to_string(), 1)]
        );
    }

    #[tokio::test]
    async fn workspace_legacy_alias_is_used_only_while_unambiguous() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let first = crate::workspace::identity("/work/client-a/api").unwrap();
        let second = crate::workspace::identity("/personal/api").unwrap();

        assert_eq!(
            db.register_workspace_scope(&first).unwrap(),
            vec![first.id.clone(), "api".to_string(), "playbook".to_string()]
        );
        assert_eq!(
            db.register_workspace_scope(&second).unwrap(),
            vec![second.id.clone(), "playbook".to_string()]
        );
        assert_eq!(
            db.register_workspace_scope(&first).unwrap(),
            vec![first.id.clone(), "playbook".to_string()]
        );

        // Read-only lookups never change ownership.
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        db.register_workspace_scope(&first).unwrap();
        assert_eq!(
            db.workspace_scope(&second).unwrap(),
            vec![second.id.clone(), "playbook".to_string()]
        );
        assert_eq!(
            db.workspace_scope(&first).unwrap(),
            vec![first.id, "api".to_string(), "playbook".to_string()]
        );
    }

    #[tokio::test]
    async fn fresh_database_does_not_create_graph_edges() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        drop(db);

        let conn = Connection::open(dir.path().join("memory.db")).unwrap();
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'graph_edges')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!exists);
    }

    #[tokio::test]
    async fn legacy_graph_edges_survive_reopen_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("memory.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE graph_edges (
                source TEXT NOT NULL,
                target TEXT NOT NULL,
                predicate TEXT NOT NULL,
                meta TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL,
                PRIMARY KEY (source, target, predicate)
            ) WITHOUT ROWID;
            INSERT INTO graph_edges (source, target, predicate, meta, created_at)
            VALUES ('alpha', 'beta', 'depends_on', '{"weight":1}', '2026-01-02T03:04:05Z');
            "#,
        )
        .unwrap();
        let original_schema: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'graph_edges'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        drop(conn);

        let db = Database::new(dir.path()).await.unwrap();
        drop(db);

        let conn = Connection::open(&db_path).unwrap();
        let reopened_schema: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'graph_edges'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let row: (String, String, String, String, String) = conn
            .query_row(
                "SELECT source, target, predicate, meta, created_at FROM graph_edges",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(reopened_schema, original_schema);
        assert_eq!(
            row,
            (
                "alpha".to_string(),
                "beta".to_string(),
                "depends_on".to_string(),
                r#"{"weight":1}"#.to_string(),
                "2026-01-02T03:04:05Z".to_string(),
            )
        );
    }

    #[tokio::test]
    async fn fresh_database_does_not_create_session_summaries() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        drop(db);

        let conn = Connection::open(dir.path().join("memory.db")).unwrap();
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'session_summaries')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!exists);
    }

    #[tokio::test]
    async fn legacy_session_summaries_survive_reopen_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("memory.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE session_summaries (
                id TEXT PRIMARY KEY,
                project TEXT NOT NULL,
                session_id TEXT NOT NULL,
                summary TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            INSERT INTO session_summaries (id, project, session_id, summary, created_at)
            VALUES ('s1', 'alpha', 'one', 'alpha summary', '2026-01-02T03:04:05Z');
            "#,
        )
        .unwrap();
        let original_schema: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'session_summaries'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        drop(conn);

        let db = Database::new(dir.path()).await.unwrap();
        drop(db);

        let conn = Connection::open(&db_path).unwrap();
        let reopened_schema: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'session_summaries'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let row: (String, String, String, String, String) = conn
            .query_row(
                "SELECT id, project, session_id, summary, created_at FROM session_summaries",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(reopened_schema, original_schema);
        assert_eq!(
            row,
            (
                "s1".to_string(),
                "alpha".to_string(),
                "one".to_string(),
                "alpha summary".to_string(),
                "2026-01-02T03:04:05Z".to_string(),
            )
        );
    }

    #[tokio::test]
    async fn lightweight_dashboard_queries_do_not_require_embedding_decode() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        db.insert_chunk(&sample_chunk(
            "alpha",
            "first decision",
            Importance::Decision,
        ))
        .unwrap();
        db.insert_chunk(&sample_chunk("alpha", "second note", Importance::Log))
            .unwrap();
        db.insert_chunk(&sample_chunk("beta", "project fact", Importance::Knowledge))
            .unwrap();

        let stats = db.collection_stats(10).unwrap();
        assert_eq!(stats[0].name, "alpha");
        assert_eq!(stats[0].chunk_count, 2);
        assert_eq!(stats[1].name, "beta");
        assert_eq!(stats[1].chunk_count, 1);
    }

    #[tokio::test]
    async fn legacy_schema_is_migrated_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("memory.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE chunks (
                id TEXT PRIMARY KEY,
                project TEXT NOT NULL,
                document TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE facts (
                id TEXT PRIMARY KEY,
                subject TEXT NOT NULL,
                predicate TEXT NOT NULL,
                object TEXT NOT NULL,
                timestamp TEXT NOT NULL,
                source_session TEXT
            );
            CREATE TABLE servers (
                name TEXT PRIMARY KEY,
                host TEXT NOT NULL,
                user TEXT NOT NULL,
                password TEXT NOT NULL,
                port INTEGER NOT NULL DEFAULT 22,
                updated TEXT NOT NULL
            );
            CREATE TABLE notes (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated TEXT NOT NULL
            );
            "#,
        )
        .unwrap();
        drop(conn);

        let db = Database::new(dir.path()).await.unwrap();
        db.insert_chunk(&sample_chunk(
            "legacy",
            "migrated chunk",
            Importance::Knowledge,
        ))
        .unwrap();

        assert_eq!(db.chunk_count_by_project("legacy").unwrap(), 1);

        // facts, servers, and notes never had a production write path, so an
        // upgraded store drops them instead of migrating their columns. A
        // rebuilt store and an upgraded one must expose the same table set.
        let conn = db.pool.get().unwrap();
        for table in ["facts", "servers", "notes"] {
            let present: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    params![table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 0, "legacy table {table} should be dropped on open");
        }
    }

    #[tokio::test]
    async fn gc_rechecks_restore_and_retrash_after_candidate_selection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Database::new(dir.path()).await?;
        let chunk = sample_chunk("p", "keep restored data", Importance::Knowledge);
        db.insert_chunk(&chunk)?;
        let old = "2000-01-01T00:00:00Z";
        let cutoff = "2000-02-01T00:00:00Z";
        db.trash_chunk(&chunk.id, old)?;
        assert_eq!(
            db.expired_trash_ids(cutoff)?,
            std::slice::from_ref(&chunk.id)
        );
        db.restore_chunk(&chunk.id)?;
        assert!(!db.delete_expired_trash(&chunk.id, cutoff, |_| panic!("archived restored row"))?);
        assert_eq!(db.get_chunk(&chunk.id)?.unwrap().project, "p");
        db.trash_chunk(&chunk.id, "2000-01-01")?;
        assert!(!db.delete_expired_trash(&chunk.id, cutoff, |_| panic!("invalid timestamp"))?);
        db.restore_chunk(&chunk.id)?;
        db.trash_chunk(&chunk.id, "2000-03-01T00:00:00Z")?;
        assert!(!db.delete_expired_trash(&chunk.id, cutoff, |_| panic!("archived fresh trash"))?);
        assert!(
            db.delete_expired_trash(&chunk.id, "2000-04-01T00:00:00Z", |row| assert_eq!(
                row.id,
                chunk.id
            ))?
        );
        assert!(db.get_chunk(&chunk.id)?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn trash_chunk_preserves_original_project() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let chunk = sample_chunk("my-project", "hello world", Importance::Log);
        let id = chunk.id.clone();
        db.insert_chunk(&chunk).unwrap();

        let now = Utc::now().to_rfc3339();
        let moved = db.trash_chunk(&id, &now).unwrap();
        assert!(moved, "trash_chunk should return true");

        let trashed = db.get_chunk(&id).unwrap().unwrap();
        assert_eq!(trashed.project, "_trash");
        assert_eq!(
            trashed.metadata.original_project.as_deref(),
            Some("my-project")
        );
        assert!(trashed.metadata.trashed_at.is_some());
    }

    #[tokio::test]
    async fn restore_chunk_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let chunk = sample_chunk("my-project", "round trip test", Importance::Log);
        let id = chunk.id.clone();
        db.insert_chunk(&chunk).unwrap();

        let now = Utc::now().to_rfc3339();
        db.trash_chunk(&id, &now).unwrap();

        let restored = db.restore_chunk(&id).unwrap().expect("should restore");
        assert_eq!(restored.project, "my-project");
        assert!(restored.metadata.original_project.is_none());
        assert!(restored.metadata.trashed_at.is_none());

        let in_db = db.get_chunk(&id).unwrap().unwrap();
        assert_eq!(in_db.project, "my-project");
    }

    #[tokio::test]
    async fn trash_chunk_noop_when_already_trashed() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let chunk = sample_chunk("proj", "doc", Importance::Log);
        let id = chunk.id.clone();
        db.insert_chunk(&chunk).unwrap();

        let now = Utc::now().to_rfc3339();
        assert!(db.trash_chunk(&id, &now).unwrap());
        assert!(!db.trash_chunk(&id, &now).unwrap(), "already in trash");
    }

    #[tokio::test]
    async fn semantic_dedup_alias_keeps_queued_id_resolvable() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let chunk = sample_chunk("proj", "canonical memory", Importance::Knowledge);
        let canonical_id = chunk.id.clone();
        db.insert_chunk(&chunk).unwrap();
        db.insert_memory_alias("queued-id", &canonical_id).unwrap();

        let resolved = db.get_chunk("queued-id").unwrap().expect("alias resolves");
        assert_eq!(resolved.id, canonical_id);
        assert_eq!(resolved.document, "canonical memory");
        assert_eq!(db.canonical_chunk_id("queued-id").unwrap(), resolved.id);
        assert!(
            db.trash_chunk("queued-id", &Utc::now().to_rfc3339())
                .unwrap()
        );
        assert_eq!(
            db.get_chunk("queued-id").unwrap().unwrap().project,
            "_trash"
        );
    }

    #[tokio::test]
    async fn operational_jobs_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let chunk = sample_chunk("proj", "useful memory", Importance::Knowledge);
        let chunk_id = chunk.id.clone();
        db.insert_chunk(&chunk).unwrap();
        let now = Utc::now();
        db.upsert_processing_job(&ProcessingJob {
            id: "job-test".to_string(),
            operation: "embed_and_store".to_string(),
            target_id: chunk_id.clone(),
            state: "succeeded".to_string(),
            canonical_id: None,
            adapter: "test".to_string(),
            error: None,
            created_at: now,
            updated_at: now,
        })
        .unwrap();

        // `/stats` is the only surface that reads these rows now, and it reads
        // them as per-state counts, so assert through that summary.
        let summary = db.operations_summary().unwrap();
        assert_eq!(summary.queued_jobs, 0);
        assert_eq!(summary.running_jobs, 0);
        assert_eq!(summary.failed_jobs, 0);

        let state: String = db
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT state FROM processing_jobs WHERE id = 'job-test'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "succeeded", "job row must survive the write");
    }

    /// A store written before this change still carries `recall_events` with
    /// user query text in it. Opening it must succeed and must leave no copy
    /// of that text behind.
    #[tokio::test]
    async fn legacy_recall_events_table_is_dropped_on_open() {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = Database::new(dir.path()).await.unwrap();
            let conn = db.pool.get().unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE recall_events (
                    id TEXT PRIMARY KEY,
                    query TEXT NOT NULL,
                    project TEXT NOT NULL,
                    result_ids TEXT NOT NULL DEFAULT '[]',
                    duration_ms INTEGER NOT NULL DEFAULT 0,
                    adapter TEXT NOT NULL DEFAULT 'http',
                    created_at TEXT NOT NULL
                );
                CREATE INDEX idx_recall_events_created
                    ON recall_events(created_at DESC);
                INSERT INTO recall_events
                    (id, query, project, result_ids, duration_ms, adapter, created_at)
                VALUES
                    ('legacy-1', 'a prompt the user typed', 'proj', '[]', 5, 'http', '2026-01-01T00:00:00Z');
                "#,
            )
            .unwrap();
        }

        let reopened = Database::new(dir.path()).await.unwrap();
        let conn = reopened.pool.get().unwrap();
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name = 'recall_events'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "legacy recall_events must be dropped");

        // Reopening must still work after the drop.
        assert!(reopened.operations_summary().is_ok());
    }

    #[tokio::test]
    async fn vault_validation_accepts_empty_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        crate::crypto::validate_ciphertexts(
            "empty-vault-key",
            &db.encrypted_vault_values().unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn vault_validation_accepts_correct_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let encrypted = crate::crypto::encrypt_with_master_key("correct-key", "secret").unwrap();
        let conn = db.pool.get().unwrap();
        conn.execute(
            "INSERT INTO secrets (key, kind, value, note, updated) VALUES ('sample', '', ?1, '', ?2)",
            params![encrypted, Utc::now().to_rfc3339()],
        )
        .unwrap();
        crate::crypto::validate_ciphertexts("correct-key", &db.encrypted_vault_values().unwrap())
            .unwrap();
    }

    #[tokio::test]
    async fn vault_validation_rejects_wrong_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let encrypted = crate::crypto::encrypt_with_master_key("correct-key", "secret").unwrap();
        db.pool
            .get()
            .unwrap()
            .execute(
                "INSERT INTO secrets (key, kind, value, note, updated) VALUES ('sample', '', ?1, '', ?2)",
                params![encrypted, Utc::now().to_rfc3339()],
            )
            .unwrap();
        assert!(
            crate::crypto::validate_ciphertexts(
                "wrong-key",
                &db.encrypted_vault_values().unwrap(),
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn vault_validation_rejects_corrupt_ciphertext() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        db.pool
            .get()
            .unwrap()
            .execute(
                "INSERT INTO secrets (key, kind, value, note, updated) VALUES ('sample', '', '$enc$corrupt', '', ?1)",
                params![Utc::now().to_rfc3339()],
            )
            .unwrap();
        assert!(
            crate::crypto::validate_ciphertexts(
                "correct-key",
                &db.encrypted_vault_values().unwrap(),
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn secret_ciphertext_is_bound_to_its_database_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        crate::crypto::init_crypto(Some("row-bound-key")).unwrap();
        let now = Utc::now();
        for (key, value) in [("alpha", "value-a"), ("beta", "value-b")] {
            db.insert_secret(&Secret {
                key: key.to_string(),
                kind: String::new(),
                value: value.to_string(),
                note: String::new(),
                updated: now,
            })
            .unwrap();
        }
        let conn = db.pool.get().unwrap();
        let alpha: String = conn
            .query_row("SELECT value FROM secrets WHERE key = 'alpha'", [], |row| {
                row.get(0)
            })
            .unwrap();
        let beta: String = conn
            .query_row("SELECT value FROM secrets WHERE key = 'beta'", [], |row| {
                row.get(0)
            })
            .unwrap();
        conn.execute(
            "UPDATE secrets SET value = ?1 WHERE key = 'alpha'",
            params![beta],
        )
        .unwrap();
        conn.execute(
            "UPDATE secrets SET value = ?1 WHERE key = 'beta'",
            params![alpha],
        )
        .unwrap();
        assert!(db.get_secret("alpha").is_err());
        assert!(db.get_secret("beta").is_err());
    }

    #[tokio::test]
    async fn secret_rows_never_fall_back_to_stored_text() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(dir.path()).await.unwrap();
        let conn = db.pool.get().unwrap();
        for (key, value) in [("plain", "plaintext-value"), ("corrupt", "$enc$not-base64")] {
            conn.execute(
                "INSERT INTO secrets (key, kind, value, note, updated) VALUES (?1, '', ?2, '', ?3)",
                params![key, value, Utc::now().to_rfc3339()],
            )
            .unwrap();
            assert!(db.get_secret(key).is_err());
        }
    }

    #[tokio::test]
    async fn startup_marks_interrupted_jobs_failed() {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = Database::new(dir.path()).await.unwrap();
            let now = Utc::now();
            db.upsert_processing_job(&ProcessingJob {
                id: "interrupted".to_string(),
                operation: "embed_and_store".to_string(),
                target_id: "manual-x".to_string(),
                state: "running".to_string(),
                canonical_id: None,
                adapter: "test".to_string(),
                error: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        }
        let reopened = Database::new(dir.path()).await.unwrap();
        assert_eq!(reopened.operations_summary().unwrap().failed_jobs, 1);

        let (state, error): (String, Option<String>) = reopened
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT state, error FROM processing_jobs WHERE id = 'interrupted'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, "failed");
        assert_eq!(error.as_deref(), Some("interrupted by service restart"));
    }
}
