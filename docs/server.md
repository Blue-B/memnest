# Server

<!-- markdownlint-disable MD013 MD033 -->

[English](server.md) | [한국어](server.ko.md)

The server is a single process written in Rust with [axum](https://github.com/tokio-rs/axum) and Tokio. It listens on `127.0.0.1:3111`, so only programs on the same machine can reach it unless you change that.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/server-dark.svg">
    <img src="assets/server-light.svg" alt="HTTP and MCP requests pass an access check, MCP over stdio does not. All of them use the same operations, which share SQLite, the vectors, the keyword index and the embedding model." width="960">
  </picture>
</p>

## Ways in

| Way in | Used by |
| --- | --- |
| HTTP API, JSON | the pi extension, `memnest watch`, `memnest hook`, your own scripts |
| MCP over HTTP, `POST /mcp` | Claude Code, Codex, Cursor and other MCP clients |
| MCP over stdio, `memnest --mcp` | clients that can only start their own process |

All three run the same code, so a memory saved through one is visible in the others. The MCP endpoint answers with plain JSON and does not open an event stream.

## Access check

One of three modes applies to every HTTP request.

| Mode | Turned on by | Who gets in |
| --- | --- | --- |
| Local | nothing, this is the default | Any program on this machine. Requests from other websites are refused. |
| Token | `MEMNEST_TOKEN` | Requests with `Authorization: Bearer <token>` |
| Policy | `MEMNEST_ACCESS_POLICY` | Named users, each with their own token and project permissions. See [team access](team-access.md). |

The vault is stricter. Even in local mode it asks for the token in `~/.memnest/api-token`, a file only your user account can read.

The server refuses to start on an address other than `127.0.0.1` without a token or a policy. It has no TLS of its own.

MCP over stdio skips the check, because the client that started the process already runs as you.

## Endpoints

| Group | Endpoints |
| --- | --- |
| Memories | `POST /search`, `/add`, `/update`, `/delete`, `/restore`, `/purge`, `/recent`, `/reviewed`, `GET /chunk/{id}` |
| Task cards | `POST /task-card`, `/task-card/hook` |
| Vault | `GET` and `POST /secrets`, `GET` and `DELETE /secrets/{key}` |
| Maintenance | `POST /prune`, `/retention`, `/warm` |
| Status | `GET /health`, `/stats`, `/audit` |
| MCP | `POST /mcp` |

```bash
curl -s http://127.0.0.1:3111/search -H 'content-type: application/json' \
  -d '{"query": "staging port", "cwd": "/work/shop"}'
```

## Background work

| Work | When |
| --- | --- |
| Expiry and emptying the trash | two minutes after the start, then once a day |
| Daily backup | at the start, then checked every hour |
| Unloading the embedding model | after 15 minutes without use |
| Writing the vector file | after 128 changes and when the server stops |

## Crashes and restarts

A memory and its index job are written to SQLite in one transaction. If the process dies before the indexes are updated, the job is still there and the next start finishes it.

Only one process can write to a data directory. A second server, or an `--mcp` process next to a running service, stops with an error instead of damaging the data.

## Installed services

| System | Server | Watcher |
| --- | --- | --- |
| Linux (systemd, user) | `memnest.service` | `memnest-watch.service` |
| macOS (launchd) | `io.memnest.service` | `io.memnest.watch` |
| Windows (Task Scheduler) | `Memnest` | `Memnest Watch` |
