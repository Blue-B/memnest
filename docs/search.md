# How search works

<!-- markdownlint-disable MD013 MD033 -->

[English](search.md) | [한국어](search.ko.md)

Every question is searched twice. One search compares meaning and finds a paraphrase. The other compares words and finds an exact port number or function name. The two lists are then merged.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/search-dark.svg">
    <img src="assets/search-light.svg" alt="A question goes through embedding and exact kNN on one side and BM25 on the other. The lists are merged with RRF, adjusted, thinned out with MMR and returned." width="860">
  </picture>
</p>

## Scope

| Request | What is searched |
| --- | --- |
| Current folder (the default for agents) | That folder's own records and the shared `playbook` |
| `project="name"` | One collection |
| `project="all"` | Everything except the trash and replaced versions |

If another project holds clearly better matches, the answer adds one line with that project's name and a count. It never shows the text.

## By meaning

An embedding model turns text into a list of numbers, a vector. Texts about the same thing get vectors that point in similar directions, even when they share no words or use different languages.

| Part | Value |
| --- | --- |
| Model | `intfloat/multilingual-e5-base` |
| Runtime | ONNX Runtime on the CPU, inside the server |
| Vector | 768 numbers |
| Input | The first 512 tokens of a text |
| Comparison | Cosine distance |

The server then runs a k-nearest-neighbour (kNN) search: it compares the question with every vector in scope and keeps the 80 closest.

### Why the comparison is exact

Vector databases often use HNSW, a graph that finds near neighbours by visiting only a few of the vectors. It is fast on millions of records and can miss the closest one. memnest used it up to 0.7.0. Conversations contain many almost identical turns, and in those clusters the graph did miss the best match.

Since 0.8.0 every vector is compared. For about 80,000 records this takes around 10 ms on a desktop CPU. The cost grows in step with the number of records. The vector file is still named `index.hnsw` because the same library stores the vectors, but its graph is not used for searching.

## By words

[Tantivy](https://github.com/quickwit-oss/tantivy) keeps an inverted index: for each word, the records that contain it. BM25 scores a record higher when it contains the question's rarer words, and lower when the match is only a small part of a long text. The best 80 are kept.

Korean attaches particles to words, so `OpenCode에서` would not match `OpenCode`. memnest searches the bare name as well, and tries common particles for a single Korean word.

## Merging

The two scores have different scales and cannot be added. Reciprocal rank fusion (RRF) uses positions instead. With ranks counted from 0:

```text
fused = (10 / (10 + meaning rank) + 0.5 × 10 / (10 + word rank)) / 1.5
```

A record that is first in both lists gets 1.0. The word list counts half as much as the meaning list.

## Adjusting the order

| Signal | Effect on the order |
| --- | --- |
| Position after merging | up to +0.10 |
| Share of the question's words found in the text | up to +0.08 |
| The turn before or after also matches | up to +0.015 |
| Kind and importance | a saved fact ends up 0.08 above a conversation turn |
| Age | down to −0.03, reached after about five weeks |

The first two rows decide most results. Kind and age mainly settle close calls.

A record has to share a word with the question or be close enough in meaning (cosine distance 0.7 or less). A question in another language than the text usually shares no word with it, so its results are ordered by meaning alone.

Finally, maximal marginal relevance (MMR, λ = 0.5) removes near-duplicates, so three copies of one conversation do not fill the answer.

The `score` in a result is only useful for comparing results of one search. It is not a probability, and a result does not prove that the store contains the answer.

## Speed

Median times on a copy of a real store with 84,000 records (Ryzen 5 9600X, no GPU):

| Search | New question | Same question again |
| --- | --- | --- |
| All projects | 51 ms | 20 ms |
| Current folder | 75 ms | 50 ms |

A new question needs an embedding first, which is most of the difference. After 15 idle minutes the model is unloaded to free memory. Sending a prompt in pi, Claude Code or Codex loads it again, so it is usually ready by the time the agent searches.

Quality measurements are on the [benchmarks](benchmarks.md) page.

## In the source

| Step | File |
| --- | --- |
| Embedding | `core/src/embedding/mod.rs` |
| Vector and keyword indexes | `core/src/index/mod.rs` |
| RRF | `core/src/index/hybrid.rs` |
| Candidates, order, MMR | `core/src/server/api.rs` |
| All weights | `core/src/config.rs` |
