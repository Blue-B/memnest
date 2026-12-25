use anyhow::{Context, Result, anyhow};
use fastembed::{EmbeddingModel, InitOptions, TextEmbedding};
use fs2::FileExt;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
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

    /// Never waits: a model that is loading or embedding right now counts as loaded.
    pub fn is_loaded(&self) -> bool {
        match self.model.try_lock() {
            Ok(slot) => slot.model.is_some(),
            Err(error) => matches!(error, std::sync::TryLockError::WouldBlock),
        }
    }

    /// Loads a released model, so that the search that follows does not wait for it.
    pub fn warm(&self) {
        if !self.keep_loaded {
            return;
        }
        let Ok(mut slot) = self.model.lock() else {
            return;
        };
        match self.ensure_model(&mut slot.model) {
            Ok(_) => slot.last_used = Instant::now(),
            Err(error) => tracing::warn!("embedding model not loaded ahead of a search: {error:#}"),
        }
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
    let graph = cached_model_file(&opts.model_name, cache_dir);
    if let Some(graph) = &graph
        && let Err(error) = map_weights(graph)
    {
        tracing::warn!("loading the embedding model without mapped weights: {error:#}");
    }
    let mut loaded = TextEmbedding::try_new(opts.clone());
    if let (Err(error), Some(graph)) = (&loaded, &graph) {
        tracing::warn!("loading the original embedding model again: {error:#}");
        // Fails when another process restored it first; load again either way.
        let _ = restore_original(graph);
        loaded = TextEmbedding::try_new(opts);
    }
    loaded.context(
        "failed to initialize embedding model. \
         If this is the first run, an internet connection is required to download the model. \
         If you are offline, run 'memnest' on a machine with internet first, then copy the model cache directory."
    )
}

/// The downloaded model as it sits next to the file that uses its weights.
const ORIGINAL_MODEL: &str = "model.original.onnx";
/// Smaller tensors stay in the graph file, where a separate mapping would not pay off.
const MIN_MAPPED_BYTES: u64 = 64 * 1024;

/// Where fastembed finds the model in `cache_dir`, if it has been downloaded there.
fn cached_model_file(model: &EmbeddingModel, cache_dir: &Path) -> Option<PathBuf> {
    let info = TextEmbedding::get_model_info(model).ok()?;
    let repo = cache_dir.join(format!("models--{}", info.model_code.replace('/', "--")));
    let revision = std::fs::read_to_string(repo.join("refs/main")).ok()?;
    let file = repo.join("snapshots").join(revision).join(&info.model_file);
    file.is_file().then_some(file)
}

/// Serializes the processes that swap the file at `graph`; the lock ends with the handle.
fn lock_model(graph: &Path) -> Result<File> {
    let lock = File::create(graph.with_extension("onnx.lock"))?;
    FileExt::lock_exclusive(&lock)?;
    Ok(lock)
}

/// ONNX Runtime copies weights stored inside the model file but maps weights the
/// file only points to. Replace the model with a graph of about 1 MB that points
/// into the original, kept beside it under a second name. No weight is rewritten.
/// The rename is the only visible step, so a reader always finds a whole model.
fn map_weights(graph: &Path) -> Result<()> {
    if std::fs::metadata(graph)?.len() < MIN_MAPPED_BYTES {
        return Ok(());
    }
    let _lock = lock_model(graph)?;
    let started = Instant::now();
    let mut model = BufReader::new(File::open(graph)?);
    let end = model.get_ref().metadata()?.len();
    let mut small = Vec::new();
    // ModelProto.graph, GraphProto.initializer, TensorProto.raw_data
    if !point_to_weights(&mut model, end, &[7, 5, 9], &mut small)? {
        return Ok(());
    }
    drop(model);
    let original = graph.with_file_name(ORIGINAL_MODEL);
    if original.exists() {
        std::fs::remove_file(&original)?;
    }
    std::fs::hard_link(graph.canonicalize()?, &original)?;
    let partial = graph.with_extension("onnx.partial");
    let mut file = File::create(&partial)?;
    file.write_all(&small)?;
    file.sync_all()?;
    drop(file);
    // The second name must be on disk before anything points to it.
    #[cfg(unix)]
    if let Some(dir) = graph.parent() {
        File::open(dir)?.sync_all()?;
    }
    std::fs::rename(&partial, graph)?;
    tracing::info!(
        "embedding model weights set up for mapping in {:?}",
        started.elapsed()
    );
    Ok(())
}

/// Undoes `map_weights`.
fn restore_original(graph: &Path) -> Result<()> {
    let _lock = lock_model(graph)?;
    std::fs::rename(graph.with_file_name(ORIGINAL_MODEL), graph)?;
    Ok(())
}

/// Copies the protobuf message that ends at `end`, following `path` down to the
/// tensor bytes and writing a reference into `ORIGINAL_MODEL` for each large one.
/// Returns whether there was any.
fn point_to_weights(
    model: &mut BufReader<File>,
    end: u64,
    path: &[u64],
    out: &mut Vec<u8>,
) -> Result<bool> {
    let mut found = false;
    loop {
        let start = model.stream_position()?;
        if start == end {
            return Ok(found);
        }
        let key = read_varint(model)?;
        let len = match key & 7 {
            0 => read_varint(model).map(|_| 0)?,
            1 => 8,
            2 => read_varint(model)?,
            5 => 4,
            kind => anyhow::bail!("unexpected field type {kind} in the model file"),
        };
        let body = model.stream_position()?;
        let next = body
            .checked_add(len)
            .filter(|next| *next <= end)
            .context("the model file is cut short")?;
        let on_path = key == path[0] << 3 | 2;
        if on_path && path.len() > 1 {
            let mut inner = Vec::new();
            found |= point_to_weights(model, next, &path[1..], &mut inner)?;
            write_bytes(out, path[0], &inner);
        } else if on_path && len >= MIN_MAPPED_BYTES {
            for (name, value) in [
                ("location", ORIGINAL_MODEL.to_string()),
                ("offset", body.to_string()),
                ("length", len.to_string()),
            ] {
                // TensorProto.external_data, a list of StringStringEntryProto
                let mut entry = Vec::new();
                write_bytes(&mut entry, 1, name.as_bytes());
                write_bytes(&mut entry, 2, value.as_bytes());
                write_bytes(out, 13, &entry);
            }
            // TensorProto.data_location = EXTERNAL
            out.extend([14 << 3, 1]);
            model.seek(SeekFrom::Start(next))?;
            found = true;
        } else {
            model.seek(SeekFrom::Start(start))?;
            model.by_ref().take(next - start).read_to_end(out)?;
        }
    }
}

fn read_varint(input: &mut impl Read) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let mut byte = [0];
        input.read_exact(&mut byte)?;
        value |= u64::from(byte[0] & 0x7f) << shift;
        if byte[0] < 0x80 {
            return Ok(value);
        }
    }
    anyhow::bail!("bad number in the model file")
}

fn write_bytes(out: &mut Vec<u8>, field: u64, bytes: &[u8]) {
    for mut value in [field << 3 | 2, bytes.len() as u64] {
        while value >= 0x80 {
            out.push(value as u8 | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }
    out.extend_from_slice(bytes);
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

    /// A model with one large and one small tensor, laid out as ONNX does.
    fn tiny_model(fill: u8) -> Vec<u8> {
        let mut graph = Vec::new();
        for (name, len) in [("large", 100_000), ("small", 16)] {
            let mut tensor = Vec::new();
            write_bytes(&mut tensor, 8, name.as_bytes());
            write_bytes(&mut tensor, 9, &vec![fill; len]);
            write_bytes(&mut graph, 5, &tensor);
        }
        let mut model = vec![1 << 3, 8]; // ir_version
        write_bytes(&mut model, 7, &graph);
        model
    }

    #[test]
    fn weights_are_replaced_by_references_into_the_untouched_original() {
        let dir = tempfile::tempdir().unwrap();
        let graph = dir.path().join("model.onnx");
        let original = dir.path().join(ORIGINAL_MODEL);
        // The second round is a new model in place of an already split one.
        for fill in [7, 9] {
            // Left behind by a process that stopped before the rename.
            std::fs::write(dir.path().join("model.onnx.partial"), b"half").unwrap();
            std::fs::write(&graph, tiny_model(fill)).unwrap();
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| map_weights(&graph).unwrap());
                }
            });
            assert_eq!(std::fs::read(&original).unwrap(), tiny_model(fill));
            let small = std::fs::read(&graph).unwrap();
            assert!(small.len() < 300);
            let text = String::from_utf8_lossy(&small);
            assert!(text.contains(ORIGINAL_MODEL) && text.contains("100000"));
            let offset = tiny_model(fill)
                .windows(100)
                .position(|bytes| bytes == [fill; 100])
                .unwrap();
            assert!(text.contains(&offset.to_string()));
            // The small tensor stays inside.
            assert!(small.windows(16).any(|bytes| bytes == [fill; 16]));
            // Removed, because a write would go through to the original.
            std::fs::remove_file(&graph).unwrap();
        }
    }

    #[test]
    fn a_model_that_cannot_be_split_is_left_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let graph = dir.path().join("model.onnx");
        let whole = tiny_model(7);
        std::fs::write(&graph, &whole[..whole.len() - 1]).unwrap();
        assert!(map_weights(&graph).is_err());
        assert_eq!(std::fs::read(&graph).unwrap(), whole[..whole.len() - 1]);

        std::fs::write(&graph, &whole).unwrap();
        // Stands in for a full or read-only disk.
        std::fs::create_dir(dir.path().join("model.onnx.partial")).unwrap();
        assert!(map_weights(&graph).is_err());
        assert_eq!(std::fs::read(&graph).unwrap(), whole);
    }

    #[test]
    fn mapped_weights_give_the_same_vectors_and_a_broken_graph_falls_back() {
        let cache = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-model-cache");
        let name = "intfloat/multilingual-e5-base";
        let texts = [
            "query: where is the deploy port",
            "passage: 배포 포트는 8320",
        ];
        init_model(name, &cache).unwrap(); // Downloads it on the first run.
        let mapped = init_model(name, &cache)
            .unwrap()
            .embed(texts, None)
            .unwrap();
        let graph = cached_model_file(&EmbeddingModel::MultilingualE5Base, &cache).unwrap();
        assert!(std::fs::metadata(&graph).unwrap().len() < 10_000_000);

        std::fs::write(&graph, b"not a model").unwrap();
        let original = init_model(name, &cache)
            .unwrap()
            .embed(texts, None)
            .unwrap();
        assert!(std::fs::metadata(&graph).unwrap().len() > 1_000_000_000);
        assert_eq!(mapped, original);
    }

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
