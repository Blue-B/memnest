pub mod access;
mod cli_http;
pub mod code_evidence;
pub mod config;
pub mod crypto;
pub mod doctor;
pub mod embedding;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc_compat;
pub mod hook;
pub mod index;
pub mod lifecycle;
pub mod models;
pub mod redaction;
pub mod retrieval_evidence;
pub mod search;
pub mod search_metrics;
pub mod server;
pub mod similarity;
pub mod storage;
pub mod watch;
pub mod workspace;

use anyhow::{Context, Result};
use fs2::FileExt;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

pub struct MemorySystem {
    pub config: config::Config,
    pub access: Arc<access::AccessControl>,
    pub db: Arc<RwLock<storage::Database>>,
    pub embedder: Arc<embedding::Embedder>,
    pub vector_index: Arc<RwLock<index::VectorIndex>>,
    pub text_index: Arc<RwLock<Option<index::TextIndex>>>,
    pub lifecycle_status: Arc<RwLock<lifecycle::LifecycleStatus>>,
    pub vault_enabled: bool,
    pub secret_tools_enabled: bool,
    /// Bearer token from `<data_dir>/api-token`; see `access::middleware`.
    pub api_token: String,
    index_sync: tokio::sync::Mutex<()>,
    _writer_lock: std::fs::File,
}

impl MemorySystem {
    pub async fn new(config: config::Config) -> Result<Self> {
        let access = Arc::new(access::AccessControl::load()?);
        let writer_lock = acquire_writer_lock(&config.data_dir)?;
        secure_data_dir(&config.data_dir)?;
        #[cfg(unix)]
        if access.enabled() {
            use std::os::unix::fs::PermissionsExt;
            anyhow::ensure!(
                std::fs::metadata(&config.data_dir)?.permissions().mode() & 0o077 == 0,
                "access policy requires an owner-only data directory (mode 0700)"
            );
        }
        // Always derive an encryption key: env var takes precedence, otherwise
        // a per-install random key is created under data_dir/master.key (0600).
        // This means PAT/API key storage works out of the box.
        let master_key = crypto::resolve_master_key(&config.data_dir)?;
        crypto::init_crypto(Some(&master_key))?;
        let api_token = crypto::resolve_api_token(&config.data_dir)?;
        let database = storage::Database::new(&config.data_dir).await?;
        database.ensure_access_mode(access.enabled())?;
        let encrypted_values = database.encrypted_vault_values()?;
        if let Err(error) = crypto::validate_ciphertexts(&master_key, &encrypted_values) {
            crypto::disable_crypto()?;
            return Err(error).context("vault key validation failed");
        }
        let db = Arc::new(RwLock::new(database));
        #[cfg(not(test))]
        let model_cache = config.data_dir.join("models");
        // Unit tests use many isolated data directories. A process-wide cache
        // avoids downloading the same model once per test, including on Windows
        // where creating directory symlinks requires elevated privileges.
        #[cfg(test)]
        let model_cache =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-model-cache");
        std::fs::create_dir_all(&model_cache)?;
        let embedder = Arc::new(embedding::Embedder::new(
            &config.embed_model,
            config.embed_dim,
            &model_cache,
        )?);
        let forced_rebuild = std::env::var("MEMNEST_REBUILD_INDEXES")
            .map(|value| matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "YES"))
            .unwrap_or(false);
        let obsolete = index::recover_index_directories(&config.data_dir)?;
        let vector_persisted = index::VectorIndex::persisted(&config.data_dir);
        let text_persisted = index::TextIndex::persisted(&config.data_dir);
        let mut rebuild_indexes = forced_rebuild
            || !vector_persisted
            || !text_persisted
            || db.read().await.index_rebuild_required()?;
        let mut vector = match index::VectorIndex::new(&config.data_dir) {
            Ok(index) => index,
            Err(error) => {
                tracing::warn!("rebuilding unreadable HNSW index: {error:#}");
                rebuild_indexes = true;
                index::VectorIndex::fresh(&config.data_dir)?
            }
        };
        if text_persisted && index::TextIndex::new(&config.data_dir).is_err() {
            tracing::warn!("rebuilding unreadable Tantivy index");
            rebuild_indexes = true;
        }
        if rebuild_indexes {
            let db_guard = db.read().await;
            db_guard.begin_index_rebuild()?;
            let chunks: Vec<_> = db_guard
                .get_all_chunks_unbounded()?
                .into_iter()
                .filter(|chunk| !models::is_internal_project(&chunk.project))
                .collect();
            let vectors: Vec<(String, Vec<f32>)> = chunks
                .iter()
                .filter_map(|chunk| {
                    chunk
                        .embedding
                        .as_ref()
                        .filter(|embedding| !embedding.is_empty())
                        .map(|embedding| (chunk.id.clone(), embedding.clone()))
                })
                .collect();
            vector.rebuild(&vectors)?;
            vector.save()?;
            let text_docs: Vec<(String, String, String)> = chunks
                .into_iter()
                .map(|chunk| (chunk.id, chunk.project, chunk.document))
                .collect();
            index::TextIndex::rebuild_atomic(&config.data_dir, &text_docs)?;
            db_guard.complete_index_rebuild()?;
        } else {
            let db = db.read().await;
            for id in db.vector_delta_ids()? {
                if let Some(chunk) = db.get_chunk(&id)?
                    && chunk.id == id
                    && !models::is_internal_project(&chunk.project)
                    && let Some(embedding) = chunk.embedding
                {
                    vector.add(&id, &embedding)?;
                } else {
                    vector.remove(&id)?;
                }
            }
        }
        let vector_index = Arc::new(RwLock::new(vector));
        let text_index = Arc::new(RwLock::new(None));

        let system = Self {
            config,
            access,
            db,
            embedder,
            vector_index,
            text_index,
            lifecycle_status: Arc::new(RwLock::new(lifecycle::LifecycleStatus::default())),
            vault_enabled: true,
            secret_tools_enabled: std::env::var("MEMNEST_EXPOSE_SECRET_TOOLS")
                .is_ok_and(|value| matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "YES")),
            api_token,
            index_sync: tokio::sync::Mutex::new(()),
            _writer_lock: writer_lock,
        };
        if !rebuild_indexes {
            // Replay the same generation-checked operations as a live write.
            system.sync_pending_indexes().await?;
            // Do not keep a Tantivy writer resident just for startup recovery.
            *system.text_index.write().await = None;
        }
        for path in obsolete {
            if let Err(error) = std::fs::remove_dir_all(&path) {
                tracing::warn!("cannot remove old index {}: {error}", path.display());
            }
        }
        Ok(system)
    }

    pub async fn save(&self) -> Result<()> {
        let _sync = self.index_sync.lock().await;
        if !self.db.read().await.vector_delta_ids()?.is_empty() {
            self.checkpoint_vectors().await?;
        }
        Ok(())
    }

    // Caller holds index_sync; never clear newer, unprocessed queue entries.
    async fn checkpoint_vectors(&self) -> Result<()> {
        self.vector_index.read().await.save()?;
        self.db.read().await.finish_vector_checkpoint()
    }

    pub async fn sync_pending_indexes(&self) -> Result<()> {
        let _sync = self.index_sync.lock().await;
        let (pending, upserts) = {
            let db = self.db.read().await;
            let pending = db.pending_index_ops()?;
            let mut upserts = Vec::new();
            for (id, operation, _) in &pending {
                if operation == "upsert"
                    && let Some(chunk) = db.get_chunk(id)?
                    && chunk.id == *id
                    && !models::is_internal_project(&chunk.project)
                {
                    upserts.push(chunk);
                }
            }
            (pending, upserts)
        };
        if pending.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = pending.iter().map(|(id, _, _)| id.clone()).collect();
        let completed: Vec<(String, i64)> = pending
            .into_iter()
            .map(|(id, _, generation)| (id, generation))
            .collect();
        let text_docs: Vec<(String, String, String)> = upserts
            .iter()
            .map(|chunk| {
                (
                    chunk.id.clone(),
                    chunk.project.clone(),
                    chunk.document.clone(),
                )
            })
            .collect();
        {
            let mut guard = self.text_index.write().await;
            ensure_text_index(&mut guard, &self.config.data_dir)?.replace_many(&ids, &text_docs)?;
        }
        {
            let mut vector = self.vector_index.write().await;
            let mut updates: std::collections::HashMap<_, _> = upserts
                .iter()
                .filter_map(|chunk| Some((chunk.id.as_str(), chunk.embedding.as_deref()?)))
                .collect();
            for id in &ids {
                if let Some(embedding) = updates.remove(id.as_str()) {
                    vector.add(id, embedding)?;
                } else {
                    vector.remove(id)?;
                }
            }
        }
        self.db.read().await.complete_index_ops(&completed)?;
        if self.db.read().await.vector_delta_ids()?.len() >= 128 {
            self.checkpoint_vectors().await?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub async fn text_search(&self, query: &str, k: usize) -> Result<Vec<(String, f32)>> {
        self.text_search_projects(query, &[], k).await
    }

    pub async fn text_search_projects(
        &self,
        query: &str,
        projects: &[String],
        k: usize,
    ) -> Result<Vec<(String, f32)>> {
        self.text_search_filtered(query, projects, None, k).await
    }

    pub(crate) async fn text_search_filtered(
        &self,
        query: &str,
        projects: &[String],
        ids: Option<&[String]>,
        k: usize,
    ) -> Result<Vec<(String, f32)>> {
        let mut guard = self.text_index.write().await;
        let text = ensure_text_index(&mut guard, &self.config.data_dir)?;
        text.search_filtered(query, projects, ids, k)
    }

    #[cfg(test)]
    pub async fn add_text_doc(&self, id: &str, project: &str, text_body: &str) -> Result<()> {
        let mut guard = self.text_index.write().await;
        let text = ensure_text_index(&mut guard, &self.config.data_dir)?;
        text.add_with_project(id, project, text_body)
    }
}

/// Creates the data directory and makes it owner-only. Runs on every start, so a
/// directory created by an older version with the default umask is corrected too.
pub fn secure_data_dir(data_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) =
            std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700))
        {
            tracing::warn!(
                "could not make {} owner-only (mode 0700): {error}",
                data_dir.display()
            );
        }
    }
    Ok(())
}

pub fn acquire_writer_lock(data_dir: &Path) -> Result<std::fs::File> {
    acquire_data_lock(data_dir, "writer")
}

pub fn acquire_watch_lock(data_dir: &Path) -> Result<std::fs::File> {
    acquire_data_lock(data_dir, "watch")
}

fn acquire_data_lock(data_dir: &Path, role: &str) -> Result<std::fs::File> {
    // A watcher using a symlink and a restore using the real path share a lock.
    // Do not follow a dangling alias into a different lock during a restore.
    let normalized: std::path::PathBuf = data_dir.components().collect();
    let data_dir = normalized.as_path();
    let canonical;
    let data_dir = match data_dir.symlink_metadata() {
        Ok(_) => {
            canonical = data_dir.canonicalize()?;
            canonical.as_path()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            anyhow::ensure!(
                !data_dir
                    .components()
                    .any(|c| c == std::path::Component::ParentDir),
                "use a path without '..' for a missing data directory"
            );
            data_dir
        }
        Err(e) => return Err(e.into()),
    };
    let parent = data_dir
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let parent = std::fs::canonicalize(parent)?;
    let name = data_dir
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("memnest");
    let lock_path = parent.join(format!(".{name}.{role}.lock"));
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    lock.try_lock_exclusive()
        .with_context(|| format!("another memnest {role} already owns {}", data_dir.display()))?;
    Ok(lock)
}

fn ensure_text_index<'a>(
    slot: &'a mut Option<index::TextIndex>,
    data_dir: &Path,
) -> Result<&'a mut index::TextIndex> {
    if slot.is_none() {
        *slot = Some(index::TextIndex::new(data_dir)?);
    }
    slot.as_mut()
        .ok_or_else(|| anyhow::anyhow!("text index failed to initialize"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ChunkType, Importance, MemoryChunk, Metadata};
    use chrono::Utc;

    #[cfg(unix)]
    #[test]
    fn existing_data_directory_becomes_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
        secure_data_dir(&data).unwrap();
        let mode = std::fs::metadata(&data).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn alias_and_real_directory_share_watch_lock() -> Result<()> {
        let root = tempfile::tempdir()?;
        let real = root.path().join("data");
        let alias = root.path().join("alias");
        std::fs::create_dir(&real)?;
        std::os::unix::fs::symlink(&real, &alias)?;
        let _guard = acquire_watch_lock(&alias)?;
        assert!(acquire_watch_lock(&real).is_err());
        std::fs::rename(&real, root.path().join("old"))?;
        assert!(acquire_watch_lock(&alias.join("")).is_err());
        assert!(acquire_watch_lock(&real.join("sub/..")).is_err());
        assert!(!real.exists());
        Ok(())
    }

    #[test]
    fn data_directory_has_one_writer() {
        let temp = tempfile::tempdir().unwrap();
        let first = acquire_writer_lock(temp.path()).unwrap();
        let error = acquire_writer_lock(temp.path()).unwrap_err();
        assert!(error.to_string().contains("already owns"));
        drop(first);
        acquire_writer_lock(temp.path()).unwrap();
    }

    #[tokio::test]
    async fn restart_replays_vector_updates_and_deletes_without_rewriting_checkpoint() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let cfg = config::Config {
            data_dir: temp.path().to_owned(),
            ..Default::default()
        };
        let sys = MemorySystem::new(cfg.clone()).await?;
        let mut chunk = MemoryChunk {
            id: "old".into(),
            project: "product".into(),
            document: "needle".into(),
            embedding: Some(vec![1.0, 0.0]),
            metadata: Metadata::default(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        sys.db.write().await.insert_chunk(&chunk)?;
        sys.sync_pending_indexes().await?;
        sys.save().await?;
        let snap = temp.path().join("vectors/index.hnsw");
        let before = std::fs::read(&snap)?;
        chunk.embedding = Some(vec![]);
        sys.db.write().await.insert_chunk(&chunk)?;
        sys.sync_pending_indexes().await?;
        assert!(!sys.vector_index.read().await.contains("old"));
        chunk.id = "new".into();
        chunk.embedding = Some(vec![0.0, 1.0]);
        sys.db.write().await.insert_chunk(&chunk)?;
        sys.sync_pending_indexes().await?;
        assert_eq!(std::fs::read(&snap)?, before);
        // Both rows now appear in the delta and a newer, unsynced queue entry.
        sys.db.write().await.delete_chunk("old")?;
        chunk.document = "needle updated".into();
        sys.db.write().await.insert_chunk(&chunk)?;
        drop(sys); // No graceful-shutdown checkpoint
        let sys = MemorySystem::new(cfg.clone()).await?;
        assert_eq!(
            sys.vector_index.read().await.search(&[0.0, 1.0], 3)?[0].0,
            "new"
        );
        assert!(!sys.vector_index.read().await.contains("old"));
        assert_eq!(sys.text_search("needle", 3).await?.len(), 1);
        assert_eq!(sys.text_search("updated", 3).await?[0].0, "new");
        sys.save().await?;
        assert!(sys.db.read().await.vector_delta_ids()?.is_empty());
        drop(sys);
        assert_eq!(
            MemorySystem::new(cfg)
                .await?
                .vector_index
                .read()
                .await
                .len(),
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_directory_swap_is_recovered_only_by_the_writer() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        let config = config::Config {
            data_dir: data.to_owned(),
            ..Default::default()
        };
        let system = MemorySystem::new(config.clone()).await?;
        let artifact =
            |label: &str| data.join(format!(".{label}-{}", uuid::Uuid::new_v4().simple()));
        let previous = artifact("vectors.backup");
        let staging = artifact("vectors.staging");
        let text = artifact("text_index.staging");
        let unrelated = data.join(".vectors.staging-mine");
        let foreign = artifact("text_index.backup");
        for dir in [&staging, &text, &unrelated, &foreign] {
            std::fs::create_dir(dir)?;
        }
        std::fs::write(staging.join("index.hnsw"), b"partial")?;
        std::fs::write(text.join("meta.json"), b"partial")?;
        std::fs::write(foreign.join("notes"), b"mine")?;
        let marker = temp.path().join("same-checkpoint");
        std::fs::hard_link(data.join("vectors/index.hnsw"), &marker)?;
        std::fs::rename(data.join("vectors"), &previous)?;
        assert!(MemorySystem::new(config.clone()).await.is_err());
        assert!(previous.exists() && staging.exists() && text.exists());
        drop(system);
        let _system = MemorySystem::new(config).await?;
        assert!(!previous.exists() && !staging.exists() && !text.exists());
        assert!(unrelated.exists() && foreign.join("notes").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                std::fs::metadata(marker)?.ino(),
                std::fs::metadata(data.join("vectors/index.hnsw"))?.ino()
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn startup_repairs_queued_sqlite_write_without_vector_duplication() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let config = config::Config {
            data_dir: temp.path().to_path_buf(),
            ..Default::default()
        };

        {
            let system = MemorySystem::new(config.clone()).await?;
            let chunk = MemoryChunk {
                id: "chunk-alpha".to_string(),
                project: "product".to_string(),
                document: "durable restart marker".to_string(),
                embedding: Some(vec![1.0, 0.0, 0.0]),
                metadata: Metadata {
                    chunk_type: ChunkType::Manual,
                    importance: Importance::Knowledge,
                    ..Default::default()
                },
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            system.db.write().await.insert_chunk(&chunk)?;
            assert_eq!(system.db.read().await.pending_index_ops()?.len(), 1);
        }

        let checkpoint = temp.path().join("vectors/index.hnsw");
        let before = std::fs::read(&checkpoint)?;
        let first_restart = MemorySystem::new(config.clone()).await?;
        assert_eq!(std::fs::read(&checkpoint)?, before);
        assert_eq!(
            first_restart.db.read().await.vector_delta_ids()?,
            ["chunk-alpha"]
        );
        assert!(first_restart.text_index.read().await.is_none());
        assert_eq!(first_restart.vector_index.read().await.len(), 1);
        let text_results = first_restart.text_search("restart", 3).await?;
        assert_eq!(
            text_results.first().map(|(id, _)| id.as_str()),
            Some("chunk-alpha")
        );
        drop(first_restart);

        // Crash after a vector checkpoint rename but before clearing its delta.
        let second_restart = MemorySystem::new(config.clone()).await?;
        second_restart.vector_index.read().await.save()?;
        drop(second_restart);
        let second_restart = MemorySystem::new(config).await?;
        assert_eq!(second_restart.vector_index.read().await.len(), 1);
        second_restart.save().await?;
        let ids: Vec<String> =
            serde_json::from_slice(&std::fs::read(temp.path().join("vectors/ids.json"))?)?;
        assert_eq!(ids, ["chunk-alpha"]);
        assert!(
            second_restart
                .db
                .read()
                .await
                .pending_index_ops()?
                .is_empty()
        );
        Ok(())
    }
}
