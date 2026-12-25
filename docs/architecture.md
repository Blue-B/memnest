# Architecture

<!-- markdownlint-disable MD013 MD033 -->

[English](architecture.md) | [한국어](architecture.ko.md)

memnest is one Rust program that runs as two processes. The server owns all data and answers agents. The watcher reads the session files your agents write and sends new messages to the server.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/architecture-dark.svg">
    <img src="assets/architecture-light.svg" alt="Agents reach the memnest server over MCP or HTTP. memnest watch sends it new messages from session files. The server stores everything in ~/.memnest and keeps one daily backup." width="960">
  </picture>
</p>

Three pages go further:

- [Search](search.md): embeddings, kNN, BM25 and how the two result lists become one
- [Server](server.md): protocols, access control, background work
- [Storage](storage.md): what is saved where, and how the vault is encrypted

## Parts

| Part | What it does | Source |
| --- | --- | --- |
| `memnest` | The server: HTTP API, MCP, search, storage | `core/src/server/` |
| `memnest watch` | Follows session files of Claude Code, Codex and pi | `core/src/watch.rs` |
| `memnest hook` | Hands task cards to Claude Code and Codex when you send a prompt | `core/src/hook.rs` |
| `memnest search` | Searches session files directly, without the server | `core/src/watch/search.rs` |
| `pi-extension/` | Tools and commands for pi | `pi-extension/src/` |
| Gateway | Lets web assistants read memory through a public address | `scripts/mcp-readonly-gateway.mjs` |

## From a message to an answer

1. You talk to an agent. It writes the conversation to its own session file, as it always does.
2. The operating system tells `memnest watch` that the file changed. It reads only the new lines, one to five seconds later, and posts the visible messages to the server. Reasoning, tool output and images are left out.
3. The server masks anything that looks like a credential, computes an embedding and saves the message in SQLite. The search indexes follow.
4. Later, any connected agent calls `memory_search`. The server compares the question by meaning and by words, merges both lists and returns the best three records with their IDs.
5. The agent answers from those records, or opens the full text with `memory_get`.

## Design decisions

### Everything runs on your machine

The store holds decisions and private conversations, so the embedding model runs locally too. No request leaves the machine when something is saved or searched.

### The original text is kept

Nothing summarizes or rewrites a conversation. A summary can drop the one sentence that mattered, and it needs a model, a provider and a budget. Task cards are the exception by design: the agent doing the work writes them, and the conversation stays next to them.

### SQLite is the source of truth

The search indexes are derived from `memory.db`. If they are lost or damaged, the server rebuilds them at the next start.

### Session files instead of an integration per agent

MCP carries tool calls and does not show a server the conversation. The agents already write complete session files, so one watcher covers all of them.

### A hook must never block you

`memnest hook` runs while your prompt is being sent. If the server is down it prints nothing and exits successfully.

### Only task cards enter a prompt by themselves

Earlier versions added matching memories to every prompt. In a month of real use that happened three times, and all three were irrelevant, so agents now search when they need something.
