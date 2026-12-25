pub mod hybrid;

use anyhow::Result;
use hnsw::distance::Cosine;
use hnsw::persist;
use hnsw::{Builder, Hnsw};
use std::collections::HashSet;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use tantivy::collector::TopDocs;
use tantivy::query::{
    BooleanQuery, ConstScorer, EnableScoring, Explanation, Occur, Query, QueryParser, Scorer,
    TermQuery, Weight,
};
use tantivy::schema::{
    Field, IndexRecordOption, STORED, STRING, Schema, TEXT, TantivyDocument, Value,
};
use tantivy::{
    DocId, DocSet, Index, IndexReader, IndexWriter, SegmentReader, TERMINATED, Term, doc,
};

pub struct VectorIndex {
    dim: usize,
    data_dir: std::path::PathBuf,
    index: Hnsw<Cosine>,
    ids: Vec<String>,
    deleted: HashSet<usize>,
    /// Vector lengths, one per id. A deleted row has 0, which never ranks.
    norms: Vec<f32>,
}

impl VectorIndex {
    pub fn persisted(data_dir: &Path) -> bool {
        data_dir.join("vectors").join("index.hnsw").exists()
            && data_dir.join("vectors").join("ids.json").exists()
    }

    pub fn new(data_dir: &Path) -> Result<Self> {
        let dir = data_dir.join("vectors");
        std::fs::create_dir_all(&dir)?;

        let index_path = dir.join("index.hnsw");
        let ids_path = dir.join("ids.json");
        let deleted_path = dir.join("deleted.json");

        if index_path.exists() {
            anyhow::ensure!(ids_path.exists(), "HNSW ids sidecar is missing");
            let index = persist::load(&index_path, Cosine)
                .map_err(|e| anyhow::anyhow!("failed to load HNSW index: {}", e))?;
            let ids: Vec<String> =
                serde_json::from_reader(BufReader::new(std::fs::File::open(&ids_path)?))?;
            anyhow::ensure!(
                ids.len() == index.len(),
                "HNSW ids sidecar has {} entries for {} vectors",
                ids.len(),
                index.len()
            );
            let deleted: HashSet<usize> = if deleted_path.exists() {
                serde_json::from_reader(BufReader::new(std::fs::File::open(&deleted_path)?))?
            } else {
                HashSet::new()
            };
            anyhow::ensure!(
                deleted.iter().all(|index| *index < ids.len()),
                "HNSW deleted sidecar contains an invalid offset"
            );
            let dim = if ids.is_empty() {
                768
            } else {
                index.dim().unwrap_or(768)
            };
            let norms = (0..ids.len())
                .map(|offset| match deleted.contains(&offset) {
                    true => 0.0,
                    false => crate::similarity::norm(index.get_vector(offset)),
                })
                .collect();
            return Ok(Self {
                dim,
                data_dir: dir,
                index,
                ids,
                deleted,
                norms,
            });
        }

        Self::fresh(data_dir)
    }

    // Keep the existing file format, but build only the smallest graph the
    // library supports. Exact search uses its contiguous vector store, not edges.
    fn empty_index() -> Hnsw<Cosine> {
        Builder::new()
            .m(2)
            .ef_construction(2)
            .heuristic(false)
            .seed(42)
            .build(Cosine)
    }

    pub fn fresh(data_dir: &Path) -> Result<Self> {
        let dir = data_dir.join("vectors");
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            dim: 768,
            data_dir: dir,
            index: Self::empty_index(),
            ids: Vec::new(),
            deleted: HashSet::new(),
            norms: Vec::new(),
        })
    }

    pub fn add(&mut self, id: &str, vector: &[f32]) -> Result<()> {
        if vector.is_empty() {
            return self.remove(id);
        }
        if self.ids.is_empty() {
            self.dim = vector.len();
        }
        anyhow::ensure!(
            vector.len() == self.dim,
            "vector dimension mismatch: expected {}, got {}",
            self.dim,
            vector.len()
        );
        for (idx, existing_id) in self.ids.iter().enumerate() {
            if existing_id == id && !self.deleted.contains(&idx) {
                // A crash can leave the installed checkpoint's delta unacknowledged.
                if self.index.get_vector(idx) == vector {
                    return Ok(());
                }
                self.deleted.insert(idx);
                self.norms[idx] = 0.0;
            }
        }
        self.norms.push(crate::similarity::norm(vector));
        self.index.insert(vector.to_vec());
        self.ids.push(id.to_string());
        Ok(())
    }

    /// Exact cosine neighbours: the graph can miss even the closest vector
    /// in tight clusters of nearly identical conversation turns.
    pub fn search(&self, query: &[f32], k: usize) -> Result<Vec<(String, f32)>> {
        if query.is_empty() || self.ids.is_empty() || k == 0 {
            return Ok(vec![]);
        }
        anyhow::ensure!(
            query.len() == self.dim,
            "query dimension mismatch: expected {}, got {}",
            self.dim,
            query.len()
        );
        let query_norm = crate::similarity::norm(query);
        // One thread on purpose: memory bandwidth is the limit, and parallel
        // searches got slower when each of them used several cores.
        let mut scored = Vec::with_capacity(self.len());
        for (offset, (id, norm)) in self.ids.iter().zip(&self.norms).enumerate() {
            if *norm > 0.0
                && let Some(distance) = crate::similarity::distance_with_norms(
                    query,
                    query_norm,
                    self.index.get_vector(offset),
                    *norm,
                )
            {
                scored.push((id, distance));
            }
        }
        crate::similarity::keep_nearest(&mut scored, k);
        Ok(scored.into_iter().map(|(id, d)| (id.clone(), d)).collect())
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        for (idx, existing_id) in self.ids.iter().enumerate() {
            if existing_id == id {
                self.deleted.insert(idx);
                self.norms[idx] = 0.0;
            }
        }
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        let parent = self
            .data_dir
            .parent()
            .ok_or_else(|| anyhow::anyhow!("vector index has no parent directory"))?;
        let staging = parent.join(format!(
            ".vectors.staging-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&staging)?;
        let result = (|| {
            let index_path = staging.join("index.hnsw");
            persist::save(&self.index, &index_path)
                .map_err(|e| anyhow::anyhow!("failed to save HNSW index: {}", e))?;
            // Windows rejects FlushFileBuffers on the read-only handle returned
            // by File::open, even though Unix accepts it.
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(index_path)?
                .sync_all()?;
            write_json_synced(&staging.join("ids.json"), &self.ids)?;
            write_json_synced(&staging.join("deleted.json"), &self.deleted)?;
            replace_directory(&staging, &self.data_dir)
        })();
        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn len(&self) -> usize {
        self.ids.len().saturating_sub(self.deleted.len())
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids
            .iter()
            .enumerate()
            .any(|(index, existing)| existing == id && !self.deleted.contains(&index))
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Rebuild the index from scratch, excluding deleted vectors.
    pub fn rebuild(&mut self, vectors: &[(String, Vec<f32>)]) -> Result<()> {
        self.index = Self::empty_index();
        self.ids.clear();
        self.deleted.clear();
        self.norms.clear();
        for (id, vector) in vectors {
            self.norms.push(crate::similarity::norm(vector));
            self.index.insert(vector.clone());
            self.ids.push(id.clone());
        }
        if let Some(first) = vectors.first() {
            self.dim = first.1.len();
        }
        Ok(())
    }
}

pub struct TextIndex {
    _index_dir: std::path::PathBuf,
    index: Index,
    reader: IndexReader,
    id_field: Field,
    project_field: Field,
    body_field: Field,
    writer: Option<std::sync::Mutex<IndexWriter<TantivyDocument>>>,
}

impl TextIndex {
    pub fn persisted(data_dir: &Path) -> bool {
        data_dir.join("text_index").join("meta.json").exists()
    }

    pub fn new(data_dir: &Path) -> Result<Self> {
        let index_dir = data_dir.join("text_index");
        std::fs::create_dir_all(&index_dir)?;

        let index = if index_dir.join("meta.json").exists() {
            let index = Index::open_in_dir(&index_dir)?;
            anyhow::ensure!(
                text_schema_is_compatible(&index),
                "Tantivy index schema is incompatible"
            );
            index
        } else {
            create_text_index(&index_dir)?
        };

        let schema = index.schema();
        let id_field = schema.get_field("id")?;
        let project_field = schema.get_field("project")?;
        let body_field = schema.get_field("body")?;
        let reader = index.reader()?;

        Ok(Self {
            _index_dir: index_dir,
            index,
            reader,
            id_field,
            project_field,
            body_field,
            writer: None,
        })
    }

    pub fn rebuild_atomic(data_dir: &Path, docs: &[(String, String, String)]) -> Result<()> {
        let target = data_dir.join("text_index");
        let staging = data_dir.join(format!(
            ".text_index.staging-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&staging)?;
        let result = (|| {
            let index = create_text_index(&staging)?;
            let schema = index.schema();
            let id_field = schema.get_field("id")?;
            let project_field = schema.get_field("project")?;
            let body_field = schema.get_field("body")?;
            let mut writer = index.writer(50_000_000)?;
            for (id, project, text) in docs {
                writer.add_document(doc!(
                    id_field => id.as_str(),
                    project_field => project.as_str(),
                    body_field => text.as_str(),
                ))?;
            }
            writer.commit()?;
            drop(writer);
            replace_directory(&staging, &target)
        })();
        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result
    }

    fn ensure_writer(&mut self) -> Result<()> {
        if self.writer.is_none() {
            let w = self.index.writer(50_000_000)?;
            self.writer = Some(std::sync::Mutex::new(w));
        }
        Ok(())
    }

    pub fn add_with_project(&mut self, id: &str, project: &str, text: &str) -> Result<()> {
        self.add_many_with_project(&[(id.to_string(), project.to_string(), text.to_string())])
    }

    pub fn add_many_with_project(&mut self, docs: &[(String, String, String)]) -> Result<()> {
        let ids = docs.iter().map(|(id, _, _)| id.clone()).collect::<Vec<_>>();
        self.replace_many(&ids, docs)
    }

    pub fn replace_many(
        &mut self,
        ids: &[String],
        docs: &[(String, String, String)],
    ) -> Result<()> {
        if ids.is_empty() && docs.is_empty() {
            return Ok(());
        }
        self.ensure_writer()?;
        let writer = self.writer.as_ref().unwrap();
        let mut w = writer
            .lock()
            .map_err(|_| anyhow::anyhow!("writer lock poisoned"))?;
        for id in ids {
            w.delete_term(Term::from_field_text(self.id_field, id));
        }
        for (id, project, text) in docs {
            w.add_document(doc!(
                self.id_field => id.as_str(),
                self.project_field => project.as_str(),
                self.body_field => text.as_str(),
            ))?;
        }
        w.commit()?;
        drop(w);
        self.reader.reload()?;
        Ok(())
    }

    pub fn search(&self, query: &str, k: usize) -> Result<Vec<(String, f32)>> {
        self.search_projects(query, &[], k)
    }

    pub fn search_projects(
        &self,
        query: &str,
        projects: &[String],
        k: usize,
    ) -> Result<Vec<(String, f32)>> {
        self.search_filtered(query, projects, None, k)
    }

    pub(crate) fn search_filtered(
        &self,
        query: &str,
        projects: &[String],
        ids: Option<&[String]>,
        k: usize,
    ) -> Result<Vec<(String, f32)>> {
        if query.trim().is_empty() || k == 0 || ids.is_some_and(<[String]>::is_empty) {
            return Ok(vec![]);
        }
        let searcher = self.reader.searcher();
        let parser = QueryParser::for_index(&self.index, vec![self.body_field]);
        // People type questions, not query syntax: "Caroline's", a trailing "." or a
        // leading "-" must not cost the search its keyword half. A query the parser
        // rejects is searched again as plain words.
        let expanded = expand_korean_words(query);
        let body = match parser.parse_query(&expanded) {
            Ok(body) => body,
            Err(_) => {
                let words: String = expanded
                    .chars()
                    .map(|c| if c.is_alphanumeric() { c } else { ' ' })
                    .collect();
                // Lowercase, so a bare AND, OR or NOT is a word and not an operator.
                parser.parse_query_lenient(&words.to_lowercase()).0
            }
        };
        let scoped: Box<dyn Query> = if projects.is_empty() {
            body
        } else {
            let project_terms = projects
                .iter()
                .map(|project| {
                    (
                        Occur::Should,
                        Box::new(TermQuery::new(
                            Term::from_field_text(self.project_field, project),
                            IndexRecordOption::Basic,
                        )) as Box<dyn Query>,
                    )
                })
                .collect();
            Box::new(BooleanQuery::new(vec![
                (Occur::Must, body),
                (Occur::Must, Box::new(BooleanQuery::new(project_terms))),
            ]))
        };
        // For a sparse filter, intersect postings to avoid loading unrelated documents.
        // For a dense one, reading the ranked addresses beats building a huge ID automaton.
        let total = searcher.num_docs() as usize;
        let mut eligible = None;
        let mut scoped = scoped;
        let mut limit = k;
        if let Some(ids) = ids {
            if ids.len() <= total / 2 {
                let terms = ids
                    .iter()
                    .map(|id| Term::from_field_text(self.id_field, id));
                scoped = Box::new(BooleanQuery::new(vec![
                    (Occur::Must, scoped),
                    (Occur::Must, Box::new(IdQuery(terms.collect()))),
                ]));
            } else {
                eligible = Some(ids.iter().map(String::as_str).collect::<HashSet<_>>());
                limit = total.max(1);
            }
        }
        let top_docs = searcher.search(&scoped, &TopDocs::with_limit(limit).order_by_score())?;

        let mut results = Vec::new();
        for (score, addr) in top_docs {
            let doc: TantivyDocument = searcher.doc(addr)?;
            if let Some(id) = doc.get_first(self.id_field).and_then(|v| v.as_str())
                && eligible.as_ref().is_none_or(|allowed| allowed.contains(id))
            {
                results.push((id.to_string(), score));
                if results.len() == k {
                    break;
                }
            }
        }
        Ok(results)
    }

    pub fn commit(&mut self) -> Result<()> {
        if let Some(writer) = &self.writer {
            let mut w = writer
                .lock()
                .map_err(|_| anyhow::anyhow!("writer lock poisoned"))?;
            w.commit()?;
            drop(w);
            self.reader.reload()?;
        }
        Ok(())
    }
}

/// The documents with one of these ids, each scored 1.0 like `TermSetQuery`. That
/// one walks an automaton of all ids through the dictionary; for thousands of
/// random ids, looking each one up takes a fraction of the time.
#[derive(Clone, Debug)]
struct IdQuery(Vec<Term>);

impl Query for IdQuery {
    fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(Box::new(self.clone()))
    }
}

impl Weight for IdQuery {
    fn scorer(&self, reader: &SegmentReader, boost: f32) -> tantivy::Result<Box<dyn Scorer>> {
        let mut docs = Vec::new();
        if let Some(first) = self.0.first() {
            let index = reader.inverted_index(first.field())?;
            for id in &self.0 {
                let Some(mut postings) = index.read_postings(id, IndexRecordOption::Basic)? else {
                    continue;
                };
                while postings.doc() != TERMINATED {
                    docs.push(postings.doc());
                    postings.advance();
                }
            }
        }
        // Descending, so the next document is the last one.
        docs.sort_unstable_by(|a, b| b.cmp(a));
        docs.dedup();
        Ok(Box::new(ConstScorer::new(SortedDocs(docs), boost)))
    }

    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut scorer = self.scorer(reader, 1.0)?;
        if scorer.doc() <= doc && scorer.seek(doc) == doc {
            return Ok(Explanation::new("IdQuery", 1.0));
        }
        Err(tantivy::TantivyError::InvalidArgument(format!(
            "document {doc} does not match"
        )))
    }
}

struct SortedDocs(Vec<DocId>);

impl DocSet for SortedDocs {
    fn advance(&mut self) -> DocId {
        self.0.pop();
        self.doc()
    }

    fn doc(&self) -> DocId {
        self.0.last().copied().unwrap_or(TERMINATED)
    }

    fn size_hint(&self) -> u32 {
        self.0.len() as u32
    }
}

/// The tokenizer keeps particles attached. Use ordinary terms so inflections
/// receive BM25 scores, not the constant score of a regex query.
fn expand_korean_words(query: &str) -> String {
    let mut expanded = query.to_string();
    let word = query.trim();
    if (2..=24).contains(&word.chars().count())
        && word.chars().all(|ch| ('가'..='힣').contains(&ch))
    {
        let suffixes =
            "은 는 이 가 을 를 의 에 와 과 도 만 로 으로 에서 까지 부터 에는 에도 에서는 으로는";
        for suffix in suffixes.split_whitespace() {
            expanded.push(' ');
            expanded.push_str(word);
            expanded.push_str(suffix);
        }
    } else if !query.contains(['"', ':', '+', '-', '^', '[', '{'])
        && !query
            .split_whitespace()
            .any(|w| matches!(w, "AND" | "OR" | "NOT"))
    {
        // Add the bare name (e.g. OpenCode에서 → opencode), never an arbitrary
        // substring of a non-ASCII word or an alternative to a quoted phrase.
        for token in query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_ascii())
        {
            let stem = crate::search::strip_korean_particles(token);
            if stem.len() >= 2 && stem.is_ascii() && stem.bytes().any(|b| b.is_ascii_alphabetic()) {
                expanded.push(' ');
                expanded.push_str(&stem.to_ascii_lowercase());
            }
        }
    }
    expanded
}

fn write_json_synced<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut file = BufWriter::new(std::fs::File::create(path)?);
    serde_json::to_writer(&mut file, value)?;
    file.flush()?;
    file.get_ref().sync_all()?;
    Ok(())
}

/// Called only under the writer lock. Keep backups until both indexes are usable.
pub(crate) fn recover_index_directories(data_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut obsolete = Vec::new();
    for (name, files) in [
        ("vectors", r"^(index\.hnsw|ids\.json|deleted\.json)$"),
        (
            "text_index",
            r"^(meta\.json|\.managed\.json|\.tantivy-(meta|writer)\.lock|\.tmp[a-zA-Z0-9]{6}|[0-9a-f]{32}\.(idx|pos|term|store|fast|fieldnorm|[0-9]+\.del))$",
        ),
    ] {
        let allowed = regex::Regex::new(files)?;
        let prefix = format!(".{name}.");
        let mut backups = Vec::new();
        for entry in std::fs::read_dir(data_dir)? {
            let entry = entry?;
            let filename = entry.file_name();
            let Some((kind @ ("staging" | "backup"), id)) = filename
                .to_str()
                .and_then(|s| s.strip_prefix(&prefix))
                .and_then(|s| s.split_once('-'))
            else {
                continue;
            };
            if id.len() != 32
                || !id.bytes().all(|b| b.is_ascii_hexdigit())
                || !entry.file_type()?.is_dir()
            {
                continue;
            }
            // Do not follow links, remove nested directories or touch foreign files.
            if !std::fs::read_dir(entry.path())?.all(|file| {
                file.is_ok_and(|f| {
                    f.file_type().is_ok_and(|t| t.is_file())
                        && allowed.is_match(&f.file_name().to_string_lossy())
                })
            }) {
                continue;
            }
            if kind == "backup" {
                backups.push(entry.path());
            } else {
                obsolete.push(entry.path());
            }
        }
        let target = data_dir.join(name);
        // More than one possible checkpoint: rebuild from SQLite rather than guess.
        if backups.len() == 1 && !target.try_exists()? && !target.is_symlink() {
            std::fs::rename(backups.remove(0), target)?;
        }
        obsolete.extend(backups);
    }
    Ok(obsolete)
}

fn replace_directory(staging: &Path, target: &Path) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow::anyhow!("index directory has no parent"))?;
    let backup = parent.join(format!(
        ".{}.backup-{}",
        target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("index"),
        uuid::Uuid::new_v4().simple()
    ));
    #[cfg(unix)]
    std::fs::File::open(staging)?.sync_all()?;
    let had_target = target.exists();
    if had_target {
        std::fs::rename(target, &backup)?;
    }
    if let Err(error) = std::fs::rename(staging, target) {
        if had_target {
            let _ = std::fs::rename(&backup, target);
        }
        return Err(error.into());
    }
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    if had_target {
        std::fs::remove_dir_all(backup)?;
    }
    Ok(())
}

fn create_text_index(index_dir: &Path) -> Result<Index> {
    let mut schema_builder = Schema::builder();
    schema_builder.add_text_field("id", STRING | STORED);
    schema_builder.add_text_field("project", STRING | STORED);
    schema_builder.add_text_field("body", TEXT | STORED);
    let schema = schema_builder.build();
    Index::create_in_dir(index_dir, schema).map_err(Into::into)
}

fn text_schema_is_compatible(index: &Index) -> bool {
    let schema = index.schema();
    schema.get_field("id").is_ok()
        && schema.get_field("project").is_ok()
        && schema.get_field("body").is_ok()
}

#[cfg(test)]
mod tests {
    use super::{TextIndex, VectorIndex};

    #[test]
    fn vector_index_survives_reopen() {
        let temp = tempfile::tempdir().unwrap();
        {
            let mut index = VectorIndex::new(temp.path()).unwrap();
            index.add("alpha", &[1.0, 0.0, 0.0]).unwrap();
            index.add("beta", &[0.0, 1.0, 0.0]).unwrap();
            index.save().unwrap();
        }

        let index = VectorIndex::new(temp.path()).unwrap();
        let results = index.search(&[1.0, 0.0, 0.0], 1).unwrap();
        assert_eq!(results.first().map(|(id, _)| id.as_str()), Some("alpha"));
    }

    #[test]
    fn exact_search_reads_old_graphs_and_ignores_deleted_vectors() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut index = VectorIndex::new(temp.path())?;
        index.index = super::Builder::new()
            .m(32)
            .ef_construction(400)
            .build(super::Cosine);
        index.add("updated", &[1.0, 0.0])?;
        index.add("updated", &[0.0, 1.0])?;
        index.add("removed", &[1.0, 0.0])?;
        index.remove("removed")?;
        index.add("live", &[0.8, 0.6])?;
        index.save()?;
        let reopened = VectorIndex::new(temp.path())?;
        let ids: Vec<_> = reopened
            .search(&[1.0, 0.0], 5)?
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert_eq!(ids, ["live", "updated"]);
        Ok(())
    }

    #[test]
    fn vector_index_rejects_mismatched_sidecar() {
        let temp = tempfile::tempdir().unwrap();
        let mut index = VectorIndex::new(temp.path()).unwrap();
        index.add("alpha", &[1.0, 0.0, 0.0]).unwrap();
        index.save().unwrap();
        std::fs::write(temp.path().join("vectors/ids.json"), "[]").unwrap();
        assert!(VectorIndex::new(temp.path()).is_err());
    }

    #[test]
    fn text_index_survives_reopen() {
        let temp = tempfile::tempdir().unwrap();
        {
            let mut index = TextIndex::new(temp.path()).unwrap();
            index
                .add_with_project("alpha", "workspace-a", "durable lexical marker")
                .unwrap();
            index
                .add_with_project("beta", "workspace-b", "unrelated content")
                .unwrap();
            index.commit().unwrap();
        }

        let index = TextIndex::new(temp.path()).unwrap();
        let results = index.search("durable", 3).unwrap();
        assert_eq!(results.first().map(|(id, _)| id.as_str()), Some("alpha"));
    }

    #[test]
    fn punctuation_in_a_question_keeps_the_keyword_search() {
        let temp = tempfile::tempdir().unwrap();
        let mut index = TextIndex::new(temp.path()).unwrap();
        index
            .add_with_project("alpha", "p", "the zebraquux report")
            .unwrap();
        index.commit().unwrap();
        // Each of these is rejected by the query parser as written.
        for query in [
            "zebraquux's",
            "zebraquux.",
            "-zebraquux",
            "+zebraquux",
            "(zebraquux",
            "zebraquux AND",
            "nofield:zebraquux",
            "\"zebraquux",
        ] {
            let found = index.search(query, 3).unwrap();
            assert_eq!(found.len(), 1, "{query}");
        }
        // Query syntax that parses keeps its meaning.
        assert!(index.search("\"report zebraquux\"", 3).unwrap().is_empty());
        assert!(index.search("...", 3).unwrap().is_empty());
    }

    #[test]
    fn id_filter_matches_and_scores_like_a_term_set() -> anyhow::Result<()> {
        use super::{BooleanQuery, IdQuery, Occur, Query, Term, TermQuery};
        let temp = tempfile::tempdir()?;
        let mut index = TextIndex::new(temp.path())?;
        // One commit per batch, so ids are spread over segments, and one is replaced.
        for batch in 0..4 {
            let docs: Vec<_> = (0..40)
                .map(|n| {
                    let words = "kiln ".repeat(n % 5) + &"clay ".repeat(n % 3 + 1);
                    (format!("row-{batch}-{n}"), "p".to_string(), words)
                })
                .collect();
            index.add_many_with_project(&docs)?;
        }
        index.add_with_project("row-0-7", "p", "kiln kiln kiln")?;
        let terms: Vec<_> = (0..4)
            .flat_map(|batch| (0..40).step_by(3).map(move |n| format!("row-{batch}-{n}")))
            .chain([
                "row-0-7".to_string(),
                "row-0-7".to_string(),
                "absent".to_string(),
            ])
            .map(|id| Term::from_field_text(index.id_field, &id))
            .collect();
        let run = |filter: Box<dyn Query>| {
            let body = TermQuery::new(
                Term::from_field_text(index.body_field, "kiln"),
                super::IndexRecordOption::WithFreqs,
            );
            let query = BooleanQuery::new(vec![
                (Occur::Must, Box::new(body) as Box<dyn Query>),
                (Occur::Must, filter),
            ]);
            let top = super::TopDocs::with_limit(100).order_by_score();
            index.reader.searcher().search(&query, &top)
        };
        let expected = run(Box::new(tantivy::query::TermSetQuery::new(terms.clone())))?;
        assert!(expected.len() > 40);
        assert_eq!(run(Box::new(IdQuery(terms)))?, expected);
        assert!(run(Box::new(IdQuery(Vec::new())))?.is_empty());
        Ok(())
    }

    #[test]
    fn korean_noun_finds_inflections_in_scope_only() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut index = TextIndex::new(temp.path())?;
        index.add_with_project("one", "shop", "금요일에는 배포하지 마")?;
        index.add_with_project("two", "shop", "배포 일정에서 금요일을 제외했습니다")?;
        index.add_with_project("three", "shop", "금요일밤")?;
        index.add_with_project("four", "other", "금요일")?;
        index.commit()?;
        let mut ids: Vec<_> = index
            .search_projects("금요일", &["shop".into()], 10)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        ids.sort();
        assert_eq!(ids, ["one", "two"]);
        assert_eq!(index.search("금요일", 10)?.len(), 3);
        Ok(())
    }

    #[test]
    fn korean_particle_matches_are_ranked_by_term_frequency() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut index = TextIndex::new(temp.path())?;
        index.add_with_project("once", "p", "금요일에는 출고를 쉽니다")?;
        index.add_with_project("twice", "p", "금요일에는 출고하고 금요일에는 회의한다")?;
        index.commit()?;
        let found = index.search("금요일", 2)?;
        assert_eq!(found.len(), 2);
        assert!(found[0].1 > found[1].1, "{found:?}");
        assert_eq!(found[0].0, "twice");
        Ok(())
    }

    #[test]
    fn a_latin_word_is_found_with_a_korean_particle_attached() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut index = TextIndex::new(temp.path())?;
        index.add_with_project("tool", "p", "Why we left OpenCode")?;
        index.add_with_project("other", "p", "unrelated note")?;
        index.commit()?;
        for query in [
            "opencode에서",
            "opencode에서 넘어온 이유가 뭐였지?",
            "(opencode로",
        ] {
            let found = index.search(query, 3)?;
            assert_eq!(
                found.first().map(|(id, _)| id.as_str()),
                Some("tool"),
                "{query}"
            );
            assert_eq!(found.len(), 1, "{query}");
        }
        for query in [
            "\"opencode에서 이전\"",
            "caféopencode",
            "opencodeñ",
            "opencode서버",
        ] {
            assert!(index.search(query, 3)?.is_empty(), "{query}");
        }
        Ok(())
    }

    /// Two thousand vectors in tight groups, the shape of a store full of near-equal
    /// conversation turns. Every vector must find itself first.
    #[test]
    fn vector_search_never_misses_the_closest_vector() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut index = VectorIndex::new(temp.path())?;
        let mut state = 7u32;
        let mut noise = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as f32 / 65_536.0 - 0.5
        };
        let mut vectors = Vec::new();
        for _ in 0..40 {
            let centre: Vec<f32> = (0..16).map(|_| noise()).collect();
            for _ in 0..50 {
                vectors.push(
                    centre
                        .iter()
                        .map(|value| value + noise() * 0.01)
                        .collect::<Vec<f32>>(),
                );
            }
        }
        for (number, vector) in vectors.iter().enumerate() {
            index.add(&number.to_string(), vector)?;
        }
        for (number, vector) in vectors.iter().enumerate() {
            assert_eq!(index.search(vector, 1)?[0].0, number.to_string());
        }
        Ok(())
    }

    #[test]
    fn text_search_applies_project_filter_before_ranking() {
        let temp = tempfile::tempdir().unwrap();
        let mut index = TextIndex::new(temp.path()).unwrap();
        index
            .add_with_project("target", "workspace-a", "needle scoped result")
            .unwrap();
        for number in 0..30 {
            index
                .add_with_project(
                    &format!("noise-{number}"),
                    "workspace-b",
                    "needle scoped result repeated repeated",
                )
                .unwrap();
        }

        let projects = vec!["workspace-a".to_string()];
        let results = index
            .search_projects("needle scoped result", &projects, 1)
            .unwrap();
        assert_eq!(results.first().map(|(id, _)| id.as_str()), Some("target"));
    }

    #[test]
    fn text_index_rebuilds_incompatible_schema_without_silent_empty_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let index_dir = temp.path().join("text_index");
        std::fs::create_dir_all(&index_dir).unwrap();
        let mut schema_builder = tantivy::schema::Schema::builder();
        schema_builder.add_text_field("id", tantivy::schema::STRING | tantivy::schema::STORED);
        schema_builder.add_text_field("body", tantivy::schema::TEXT | tantivy::schema::STORED);
        let old_schema = schema_builder.build();
        tantivy::Index::create_in_dir(&index_dir, old_schema).unwrap();

        assert!(TextIndex::new(temp.path()).is_err());
        TextIndex::rebuild_atomic(
            temp.path(),
            &[(
                "alpha".to_string(),
                "workspace-a".to_string(),
                "schema migration marker".to_string(),
            )],
        )
        .unwrap();
        let index = TextIndex::new(temp.path()).unwrap();
        let results = index.search("migration", 3).unwrap();
        assert_eq!(results.first().map(|(id, _)| id.as_str()), Some("alpha"));
    }
}
