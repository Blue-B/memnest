# Configuration

<!-- markdownlint-disable MD013 -->

[English](configuration.md) | [한국어](configuration.ko.md)

memnest works without any configuration. Settings are environment variables, read when a process starts.

On Linux, add them to the service and restart it:

```bash
systemctl --user edit --full memnest     # add a line such as: Environment=MEMNEST_TTL_AUTOLOG_DAYS=60
systemctl --user restart memnest
```

## Server

| Variable | Default | Effect |
| --- | --- | --- |
| `MEMNEST_DATA_DIR` | `~/.memnest` | Where data is stored. Same as `--data-dir`. |
| `MEMNEST_TOKEN` | none | Require this token for every request |
| `MEMNEST_ACCESS_POLICY` | none | Policy file for [team access](team-access.md) |
| `MEMNEST_ALLOWED_HOSTS` | none | Extra host names, comma-separated, under which a browser may reach the server |
| `MEMNEST_EXPOSE_SECRET_TOOLS` | off | `1` shows the vault tools to agents |
| `MEMNEST_MASTER_KEY` | none | Vault key to use instead of the `master.key` file |

The address is set with `--host` and `--port`.

## Search and embedding

| Variable | Default | Effect |
| --- | --- | --- |
| `MEMNEST_EMBED_IDLE_UNLOAD_SECS` | `900` | Unload the model after this many idle seconds. `0` keeps it in memory. |
| `MEMNEST_EMBED_MODEL` | `intfloat/multilingual-e5-base` | Another supported model, for example `BAAI/bge-m3` |
| `MEMNEST_EMBED_DIM` | `768` | Vector size of that model, `1024` for `BAAI/bge-m3` |
| `MEMNEST_EVIDENCE_URL`, `MEMNEST_EVIDENCE_MODEL` | none, `qwen2.5:3b` | Local Ollama address and model for `evidence_only` searches |
| `MEMNEST_REBUILD_INDEXES` | off | `1` rebuilds the search indexes at the next start |

Choose the model before you store anything. Existing records keep the vectors of the old model.

## Retention

| Variable | Default | Effect |
| --- | --- | --- |
| `MEMNEST_TRASH_RETENTION_DAYS` | `30` | Days until the trash is emptied, 0 to 3,650 |
| `MEMNEST_TTL_AUTOLOG_DAYS` | `30` | Lifetime of logs from very old versions. Captured conversations never expire. |
| `MEMNEST_ARCHIVE` | off | `1` writes a plain-text copy of a record to `archive/` before it is removed for good |

## Clients

These are read by the watcher, the hook, `memnest search --saved` and the pi extension.

| Variable | Default | Effect |
| --- | --- | --- |
| `MEMNEST_URL` | `http://127.0.0.1:3111` | Address of the server |
| `MEMNEST_TOKEN` | none | Token to send. Sent only to this machine or over HTTPS. |
| `MEMNEST_ALLOWED_MODEL_PROVIDERS` | all | pi only: providers that may read memory |

## Commands

| Command | Effect |
| --- | --- |
| `memnest` | Run the server |
| `memnest status` | Show whether the server, capture and backup are working |
| `memnest search <words>` | Search session files without the server |
| `memnest watch` | Capture conversations |
| `memnest dedupe` | Count conversations that were stored twice |
| `memnest hook` | Answer an agent's prompt hook |
| `memnest --mcp` | Run as an MCP server over stdio |
| `memnest --warmup-embedding` | Download the model now |
| `memnest --backup-dir <dir>`, `--restore-dir <dir>` | [Back up and restore](operations.md) |

`memnest <command> --help` lists the options of each command.
