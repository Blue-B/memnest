# Architecture

<!-- markdownlint-disable MD013 -->

[English](architecture.md) | [한국어](architecture.ko.md)

memnest is one Rust binary. Installed as a service it runs as two processes, a server that owns the data and a watcher that feeds it conversations. Agents talk to the server.

```mermaid
flowchart TB
    subgraph agents [Agents]
        CC[Claude Code]
        CX[Codex]
        PI[pi]
        MC[Cursor and other MCP clients]
    end
    subgraph service [memnest service]
        W[watch]
        S["server<br>127.0.0.1:3111"]
    end
    subgraph data ["~/.memnest"]
        DB[("memory.db<br>SQLite")]
        TX[text_index]
        VX[vectors]
    end
    CC & CX & MC -- MCP --> S
    CC & CX -- prompt hook --> S
    PI -- extension over HTTP --> S
    CC & CX & PI -. session files .-> W
    W -- new messages --> S
    S --> DB
    DB -. rebuilds .-> TX & VX
    S --> TX & VX
```

## Entry points

| Command | Role | Source |
| --- | --- | --- |
| `memnest` | HTTP API and MCP endpoint, indexes, lifecycle, daily backup | `core/src/server/`, `core/src/lifecycle/`, `core/src/auto_backup.rs` |
| `memnest watch` | Follows session files and sends new messages to the server | `core/src/watch.rs` |
| `memnest hook` | Answers a host's prompt hook with task cards | `core/src/hook.rs`, `core/src/server/task_cards.rs` |
| `memnest search` | Searches transcript files directly, without the server | `core/src/watch/search.rs` |
| `memnest --mcp` | MCP over stdio, for clients that start their own server | `core/src/server/mcp.rs` |

The pi extension in `pi-extension/` is a thin client. It registers the tools and commands and pins open task cards into the prompt.

## Saving

1. Strings that look like credentials are redacted.
2. The text is embedded locally.
3. The row and an index job are written in one SQLite transaction.
4. The keyword and vector indexes catch up from that job. A crash in between leaves the job in place, and the next start finishes it.

A message captured by `watch` carries the session, the working folder and an event ID, so reading the same transcript again does not store it twice.

## Searching

1. The question is embedded with the same model.
2. Two lists of up to 80 candidates are collected within the requested scope: the nearest vectors, compared exactly, and the best keyword matches (BM25).
3. The lists are merged by rank. A conversation turn gets a small boost when the turn next to it matches too.
4. Shared words, importance, kind and age adjust the order.
5. Results that say nearly the same thing are thinned out, and three are returned by default.

If another project holds clearly better matches, the reply names that project and a count, never its text. No language model runs in either path.

## Data directory

| Path | Contents |
| --- | --- |
| `memory.db` | Every memory, task card and vault entry |
| `text_index/`, `vectors/` | Search indexes, rebuilt from `memory.db` when missing |
| `models/` | The embedding model |
| `master.key` | Key for the vault |
| `api-token` | Token the vault API asks for |
| `watch-cursors.db`, `watch-state.json` | How far each session file has been read |

The daily backup is next to it, in `~/.memnest.backups`.

## Design decisions

### Embeddings run locally

The store holds decisions, corrections, and conversation history. Sending every memory and query to a hosted embedding API would contradict the local-first boundary.

The Rust engine uses `fastembed` to run ONNX models in-process without a Python sidecar. The first operation that needs embeddings downloads the selected model. `memnest --warmup-embedding` lets an operator do that before the service starts.

### multilingual-e5-base is the default

A memory store can mix languages within one project, so the default must be multilingual. The model also has to stay small enough to run beside an editor, a browser and a coding agent. `intfloat/multilingual-e5-base` is the middle choice between model size, vector size, and multilingual retrieval quality.

The model remains configurable:

```bash
MEMNEST_EMBED_MODEL=BAAI/bge-m3
MEMNEST_EMBED_DIM=1024
```

Existing vectors use the previous dimension, so changing the model requires rebuilding the vector index.

### Keyword and vector search stay separate

BM25 finds exact tokens such as a port number or crate name but can miss a paraphrase. Vector similarity finds paraphrases but can drift past the literal text. The query decides which behavior matters, and the query is unknown when a memory is written, so each memory is indexed both ways.

The two searches return incomparable scores. Reciprocal Rank Fusion combines their positions instead of adding a BM25 score to a vector distance. MMR runs after fusion so near-duplicate memories do not fill the result set.

Neither search method proves that the store contains an answer. Callers must treat returned memories as candidates to verify.

### SQLite is the source of truth

SQLite holds every original record. The Tantivy keyword index and the vector file are derived from it and can be rebuilt.

A memory row and its `index_queue` job are written in one transaction. The job is cleared after the keyword index commits and the vector change can be recovered from a checkpoint plus SQLite's changed IDs. A crash leaves enough information for startup to finish or rebuild the interrupted work.

Only one process may write a data directory. A second writer is rejected instead of racing SQLite and the indexes.

### Workspace scope uses a path hash

Memories are partitioned by working directory, but the public workspace ID is a stable hash of the normalized absolute path. This keeps two directories with the same basename separate without exposing the full local path.

An inferred search covers the current workspace plus `playbook`. A cross-project search requires `project=all`.

### Corrections preserve history

A caller replaces an outdated memory by saving the new value with `supersedes=<id>`. Both changes use one SQLite transaction and the old row moves to the hidden `_superseded` collection.

Memnest does not read source code and cannot decide that a saved statement became false. The caller that observes the change must write the correction.

### Secrets are separate from searchable memory

Ordinary memory text is stored unencrypted because the keyword and vector indexes must read it. Credential-shaped strings are redacted before storage, but pattern matching cannot catch every secret.

Credentials belong in the AES-256-GCM vault. Model-facing vault tools remain hidden unless `MEMNEST_EXPOSE_SECRET_TOOLS=1` is set for a trusted process.

### The prompt hook fails open

`memnest hook` runs while a user is sending a prompt. If the service is unavailable or another error occurs, it prints nothing and exits successfully. Task cards must not stop someone from using their agent.

### Transcript capture uses one watcher

MCP exposes tool calls but not host conversation events. `memnest watch` therefore reads the transcript files already written by pi, Claude Code, and Codex.

The watcher stores visible user and assistant text and skips system prompts, reasoning, tool traffic, images, and subagent sidechains. One capture path is smaller and easier to audit than a separate extension for every host.

### No language model rewrites the history

Transcripts are stored as they were written and stay searchable. A summary written by a model can drop the one sentence that mattered, and it would add a provider, a cost and a second version of the truth. Task cards are written by the agent that is doing the work, and the original conversation is kept beside them. See [task cards](task-cards.md).

Only task cards are added to a prompt automatically. An agent reads other memories when it asks for them.
