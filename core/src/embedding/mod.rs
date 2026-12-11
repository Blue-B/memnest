use anyhow::{Context, Result, anyhow};
use fastembed::{EmbeddingModel, InitOptions, TextEmbedding};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// Default idle time before the resident model is dropped (it reloads on the next request).
const IDLE_UNLOAD_DEFAULT_SECS: u64 = 900;

/// Maximum number of cached embeddings (FIFO eviction).
/// Each f32x768 vector ≈ 3 KB, so 512 entries ≈ 1.5 MB.
const EMBED_CACHE_CAPACITY: usize = 512;

#[derive(Default)]
struct EmbedCache {
    map: HashMap<(String, &'static str), Vec<f32>>,
    order: Vec<(String, &'static str)>,
}

impl EmbedCache {
    fn get(&self, text: &str, prefix: &'static str) -> Option<Vec<f32>> {
        self.map.get(&(text.to_string(), prefix)).cloned()
    }

    fn insert(&mut self, text: String, prefix: &'static str, value: Vec<f32>) {
        let key = (text, prefix);
        if self.map.contains_key(&key) {
            return;
        }
        if self.order.len() >= EMBED_CACHE_CAPACITY
            && let Some(oldest) = self.order.first().cloned()
        {
            self.map.remove(&oldest);
            self.order.remove(0);
        }
        self.map.insert(key.clone(), value);
        self.order.push(key);
    }
}

struct ModelSlot {
    model: Option<TextEmbedding>,
    last_used: Instant,
}

pub struct Embedder {
    model: Arc<Mutex<ModelSlot>>,
    dim: usize,
    model_name: String,
    cache_dir: PathBuf,
    keep_loaded: bool,
    cache: Mutex<EmbedCache>,
}

impl Embedder {
    pub fn new(model_name: &str, dim: usize, cache_dir: &Path) -> Result<Self> {
        // MEMNEST_EMBED_IDLE_UNLOAD_SECS=0 keeps the model loaded for the life of the process.
        let idle_secs = std::env::var("MEMNEST_EMBED_IDLE_UNLOAD_SECS")
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(IDLE_UNLOAD_DEFAULT_SECS);
        Self::build(
            model_name,
            dim,
            cache_dir,
            (idle_secs > 0).then(|| Duration::from_secs(idle_secs)),
        )
    }

    fn build(
        model_name: &str,
        dim: usize,
        cache_dir: &Path,
        idle_unload: Option<Duration>,
    ) -> Result<Self> {
        parse_embedding_model(model_name)?;
        // Default: keep model resident in memory after first load.
        // Set MEMNEST_EMBED_KEEP_LOADED=0 to opt out (e.g. for memory-constrained envs).
        let keep_loaded = env_flag("MEMNEST_EMBED_KEEP_LOADED", true);
        let model = Arc::new(Mutex::new(ModelSlot {
            model: None,
            last_used: Instant::now(),
        }));
        if keep_loaded && let Some(idle) = idle_unload {
            spawn_idle_unloader(Arc::downgrade(&model), idle);
        }
        Ok(Self {
            model,
            dim,
            model_name: model_name.to_string(),
            cache_dir: cache_dir.to_path_buf(),
            keep_loaded,
            cache: Mutex::new(EmbedCache::default()),
        })
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn is_loaded(&self) -> bool {
        self.model.lock().is_ok_and(|slot| slot.model.is_some())
    }

    pub fn encode_query(&self, text: &str) -> Result<Vec<f32>> {
        self.encode_with_prefix(text, "query: ")
    }

    pub fn encode_document(&self, text: &str) -> Result<Vec<f32>> {
        self.encode_with_prefix(text, "passage: ")
    }

    fn encode_with_prefix(&self, text: &str, prefix: &'static str) -> Result<Vec<f32>> {
        // Cache hit: avoid model invocation entirely.
        if let Ok(cache) = self.cache.lock()
            && let Some(cached) = cache.get(text, prefix)
        {
            return Ok(cached);
        }
        let input = format!("{prefix}{text}");
        let mut slot = self
            .model
            .lock()
            .map_err(|_| anyhow!("embedding model lock poisoned"))?;
        let model = self.ensure_model(&mut slot.model)?;
        let mut embeddings = model
            .embed(vec![input], None)
            .context("native embedding failed")?;
        slot.last_used = Instant::now();
        if !self.keep_loaded {
            slot.model = None;
            release_freed_memory();
        }
        let embedding = embeddings
            .pop()
            .ok_or_else(|| anyhow!("embedding provider returned empty result"))?;
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(text.to_string(), prefix, embedding.clone());
        }
        Ok(embedding)
    }

    fn ensure_model<'a>(
        &self,
        slot: &'a mut Option<TextEmbedding>,
    ) -> Result<&'a mut TextEmbedding> {
        if slot.is_none() {
            let started = Instant::now();
            *slot = Some(init_model(&self.model_name, &self.cache_dir)?);
            // Loading parses and optimizes the whole graph; give that scratch memory back.
            release_freed_memory();
            tracing::info!("embedding model loaded in {:?}", started.elapsed());
        }
        slot.as_mut()
            .ok_or_else(|| anyhow!("embedding model failed to initialize"))
    }
}

/// Drops the model once it has gone unused for `idle`. The thread ends with the `Embedder`.
fn spawn_idle_unloader(model: Weak<Mutex<ModelSlot>>, idle: Duration) {
    let tick = idle.min(Duration::from_secs(30));
    let spawned = std::thread::Builder::new()
        .name("memnest-embed-idle".into())
        .spawn(move || {
            loop {
                std::thread::sleep(tick);
                let Some(model) = model.upgrade() else { break };
                let Ok(mut slot) = model.lock() else { break };
                if slot.model.is_some() && slot.last_used.elapsed() >= idle {
                    slot.model = None;
                    drop(slot);
                    release_freed_memory();
                    tracing::info!("embedding model unloaded after {idle:?} idle");
                }
            }
        });
    if let Err(error) = spawned {
        tracing::warn!("embedding idle unloader not started: {error}");
    }
}

/// glibc keeps freed heap pages mapped; return them so RSS drops after a model unload.
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only releases free heap memory and has no preconditions.
    unsafe {
        libc::malloc_trim(0);
    }
}

fn env_flag(name: &str, default: bool) -> bool {
    std::env::var(name)
        .map(|value| {
            matches!(
                value.as_str(),
                "1" | "true" | "TRUE" | "yes" | "YES" | "on" | "ON"
            )
        })
        .unwrap_or(default)
}

fn init_model(model_name: &str, cache_dir: &Path) -> Result<TextEmbedding> {
    let model = parse_embedding_model(model_name)?;
    let opts = InitOptions::new(model)
        .with_cache_dir(cache_dir.to_path_buf())
        .with_show_download_progress(true);
    TextEmbedding::try_new(opts).context(
        "failed to initialize embedding model. \
         If this is the first run, an internet connection is required to download the model. \
         If you are offline, run 'memnest' on a machine with internet first, then copy the model cache directory."
    )
}

fn parse_embedding_model(model_name: &str) -> Result<EmbeddingModel> {
    let normalized = model_name.trim().to_ascii_lowercase().replace('_', "-");
    match normalized.as_str() {
        "intfloat/multilingual-e5-small" | "multilingual-e5-small" | "e5-small" => {
            Ok(EmbeddingModel::MultilingualE5Small)
        }
        "intfloat/multilingual-e5-base" | "multilingual-e5-base" | "e5-base" => {
            Ok(EmbeddingModel::MultilingualE5Base)
        }
        "intfloat/multilingual-e5-large" | "multilingual-e5-large" | "e5-large" => {
            Ok(EmbeddingModel::MultilingualE5Large)
        }
        "baai/bge-m3" | "bge-m3" => Ok(EmbeddingModel::BGEM3),
        "sentence-transformers/all-minilm-l6-v2" | "all-minilm-l6-v2" => {
            Ok(EmbeddingModel::AllMiniLML6V2)
        }
        "sentence-transformers/all-minilm-l12-v2" | "all-minilm-l12-v2" => {
            Ok(EmbeddingModel::AllMiniLML12V2)
        }
        "sentence-transformers/all-mpnet-base-v2" | "all-mpnet-base-v2" => {
            Ok(EmbeddingModel::AllMpnetBaseV2)
        }
        other => Err(anyhow!(
            "unsupported embedding model '{other}'. \
             Supported: intfloat/multilingual-e5-base, intfloat/multilingual-e5-large, BAAI/bge-m3"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_model_is_released_and_reloads_on_the_next_request() {
        let cache = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-model-cache");
        let embedder = Embedder::build(
            "intfloat/multilingual-e5-base",
            768,
            &cache,
            Some(Duration::from_secs(1)),
        )
        .unwrap();
        embedder.encode_query("first request").unwrap();
        assert!(embedder.is_loaded());
        std::thread::sleep(Duration::from_secs(3));
        assert!(!embedder.is_loaded());
        embedder.encode_query("second request").unwrap();
        assert!(embedder.is_loaded());
    }
}
