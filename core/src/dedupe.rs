//! One-off cleanup of conversation turns that older watchers stored more than once.
//! A row is a copy only when its origin proves it; equal text alone never is,
//! because people do say the same thing twice.
use anyhow::{Context, Result};
use memnest::{MemorySystem, config::Config, models::VISIBLE_CHUNKS_SQL};
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Both transcripts of one live turn are read in the same few watcher passes.
const SAME_MOMENT_MS: i64 = 30_000;
/// Shorter answers ("Assistant answered: Done.") can match by chance.
const LONG_ANSWER_CHARS: usize = 60;

struct Row {
    id: String,
    project: String,
    document: String,
    source: String,
    session: String,
    role: String,
    host_event: String,
    part: (i64, i64),
    captured_ms: i64,
}

#[derive(Default)]
struct Plan {
    /// The same transcript entry, read again after its file was rewritten.
    reread: Vec<String>,
    /// Claude Code's copy of a turn that pi recorded at the same moment.
    mirrored: Vec<String>,
}

type PiTurns<'a> = HashMap<(&'a str, &'a str, &'a str), Vec<&'a Row>>;

fn twins<'a>(pi: &'a PiTurns<'a>, row: &'a Row) -> impl Iterator<Item = &'a Row> {
    pi.get(&(&*row.project, &*row.role, &*row.document))
        .into_iter()
        .flatten()
        .copied()
        .filter(|twin| (twin.captured_ms - row.captured_ms).abs() <= SAME_MOMENT_MS)
}

/// Every selected row has a twin that stays: same project, role and text.
fn plan(data_dir: &Path) -> Result<Plan> {
    let db =
        Connection::open_with_flags(data_dir.join("memory.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = db.prepare(&format!(
        "SELECT id, project, document, metadata->>'source', metadata->>'session_id',
            metadata->>'role', metadata->>'$.source_ids[0]', metadata->>'sequence',
            metadata->>'total', created_at
         FROM chunks
         WHERE {VISIBLE_CHUNKS_SQL} AND metadata->>'source' LIKE '%.transcript'
           AND metadata->>'chunk_type' = 'auto_log' AND NOT metadata->>'pinned'
           AND metadata->>'session_id' <> '' AND metadata->>'$.source_ids[0]' <> ''
         ORDER BY created_at, id"
    ))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Row {
                id: row.get(0)?,
                project: row.get(1)?,
                document: row.get(2)?,
                source: row.get(3)?,
                session: row.get(4)?,
                role: row.get(5)?,
                host_event: row.get(6)?,
                part: (row.get(7)?, row.get(8)?),
                captured_ms: row
                    .get::<_, chrono::DateTime<chrono::Utc>>(9)?
                    .timestamp_millis(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut plan = Plan::default();
    let mut entries = HashSet::new();
    let mut claude = Vec::new();
    let mut pi = PiTurns::new();
    for row in &rows {
        let turn = (&*row.project, &*row.role, &*row.document);
        if !entries.insert((&row.source, &row.session, &row.host_event, row.part, turn)) {
            plan.reread.push(row.id.clone());
        } else if row.source == "pi.transcript" {
            pi.entry(turn).or_default().push(row);
        } else if row.source == "claude-code.transcript" {
            claude.push(row);
        }
    }

    // The bridge gives Claude Code its own session. A long answer appearing in
    // both at once shows which pi session it was serving.
    let mut bridged = HashSet::new();
    for row in &claude {
        if row.role == "assistant" && row.document.chars().count() > LONG_ANSWER_CHARS {
            bridged.extend(twins(&pi, row).map(|twin| (&row.session, &twin.session)));
        }
    }
    // One pi turn accounts for one turn per Claude session, so real repeats stay.
    let mut matched = HashSet::new();
    for row in &claude {
        if twins(&pi, row).any(|twin| {
            bridged.contains(&(&row.session, &twin.session))
                && matched.insert((&row.session, &twin.id))
        }) {
            plan.mirrored.push(row.id.clone());
        }
    }
    Ok(plan)
}

pub async fn run(config: Config, apply: bool) -> Result<()> {
    // Holding the writer lock keeps the plan true until it is applied.
    let system = if apply {
        let system = MemorySystem::new(config.clone()).await;
        Some(system.context("stop the memnest service before using --apply")?)
    } else {
        None
    };
    let plan = plan(&config.data_dir)?;
    println!(
        "transcript entries read again: {}\nClaude Code copies of pi turns: {}",
        plan.reread.len(),
        plan.mirrored.len()
    );
    let ids = [plan.reread, plan.mirrored].concat();
    let Some(system) = system else {
        println!(
            "preview only, nothing changed; stop the service and add --apply to move them to the trash"
        );
        return Ok(());
    };
    if ids.is_empty() {
        return Ok(());
    }

    let now = chrono::Utc::now();
    let undo = config
        .data_dir
        .join(format!("dedupe-{}.json", now.format("%Y%m%dT%H%M%SZ")));
    serde_json::to_writer(
        super::private_file(&undo)?,
        &serde_json::json!({ "ids": ids }),
    )?;
    {
        let db = system.db.write().await;
        for id in &ids {
            db.trash_chunk(id, &now.to_rfc3339())?;
        }
        // Rebuild instead of deleting one by one, which would leave the vectors on disk.
        db.begin_index_rebuild()?;
    }
    drop(system);
    MemorySystem::new(config).await?;
    println!(
        "moved {} to the trash; to undo before it is emptied, start the service and POST {} to /restore",
        ids.len(),
        undo.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use memnest::models::{MemoryChunk, Metadata};

    #[tokio::test]
    async fn only_proven_copies_are_selected() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = memnest::storage::Database::new(temp.path()).await?;
        let start = Utc::now();
        let prompt = "User said: run the whole suite again and tell me which tests fail";
        let answer =
            "Assistant answered: two tests fail, both in the importer, because of the clock";
        // (id, project, host, session, host event, seconds, text)
        for (id, project, host, session, event, at, text) in [
            ("pi-prompt", "app", "pi", "p1", "e1", 0, prompt),
            ("pi-answer", "app", "pi", "p1", "e2", 5, answer),
            ("pi-prompt-reread", "app", "pi", "p1", "e1", 900, prompt),
            ("pi-prompt-repeated", "app", "pi", "p1", "e3", 1000, prompt),
            ("bridge-prompt", "app", "claude-code", "c1", "u1", 1, prompt),
            (
                "bridge-prompt-extra",
                "app",
                "claude-code",
                "c1",
                "u2",
                2,
                prompt,
            ),
            ("bridge-answer", "app", "claude-code", "c1", "u3", 6, answer),
            (
                "bridge-prompt-later",
                "app",
                "claude-code",
                "c1",
                "u4",
                500,
                prompt,
            ),
            ("other-project", "lib", "claude-code", "c1", "u5", 6, answer),
            (
                "separate-prompt",
                "app",
                "claude-code",
                "c2",
                "u6",
                3,
                prompt,
            ),
        ] {
            db.insert_chunk(&MemoryChunk {
                id: id.into(),
                project: project.into(),
                document: text.into(),
                embedding: None,
                metadata: Metadata {
                    source: Some(format!("{host}.transcript")),
                    session_id: session.into(),
                    source_ids: vec![event.into()],
                    role: Some(if text == prompt { "user" } else { "assistant" }.into()),
                    sequence: Some(1),
                    total: Some(1),
                    ..Default::default()
                },
                created_at: start + Duration::seconds(at),
                updated_at: start,
            })?;
        }
        let plan = plan(temp.path())?;
        assert_eq!(plan.reread, ["pi-prompt-reread"]);
        assert_eq!(plan.mirrored, ["bridge-prompt", "bridge-answer"]);
        Ok(())
    }
}
