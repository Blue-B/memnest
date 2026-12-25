# Memory tools

<!-- markdownlint-disable MD013 -->

[English](tools.md) | [한국어](tools.ko.md)

These are the tools your agent sees. You normally just talk to the agent and it fills in the arguments. This page is for writing instructions, scripts or your own integration.

| Tool | Purpose |
| --- | --- |
| `memory_search` | Find records |
| `memory_get` | Read one record in full, with the turns around it |
| `memory_remember` | Save something |
| `memory_update` | Correct a saved record |
| `memory_delete` | Move a record to the trash |
| `task_card` | Save and open [task cards](task-cards.md) |
| `secret_set`, `secret_get`, `secret_list`, `secret_delete` | The [vault](storage.md#vault). Hidden unless `MEMNEST_EXPOSE_SECRET_TOOLS=1` is set. |

## Search

```text
memory_search query="staging port" cwd="/work/shop"
```

| Argument | Meaning |
| --- | --- |
| `query` | A question or keywords |
| `cwd` | Search this folder's records and `playbook` |
| `project` | Search one collection, or `all` |
| `n_results` | 1 to 50, default 3 |
| `recent_first` | Newest matches first |
| `category` | Only records saved with this category |
| `evidence_only` | Let a local Ollama model pick quotes that support an answer. Needs `MEMNEST_EVIDENCE_URL`. |

MCP clients have to give `cwd` or `project`. The pi extension fills in the current folder.

```text
[1] 2026-12-11 project=shop-api score=0.2531 id=manual_5ea65b71...
    doc_len=96 returned_chars=96
    Deploy from the release branch only, never on Fridays.
```

Long records are shortened to about 600 characters around the matching words. `doc_len` is the full length.

## Read

```text
memory_get id="transcript_9f2c..." before=2 after=2
```

`before` and `after` add up to five captured turns from the same session. `max_chars` limits the reply to 1 to 30,000 characters, 8,000 by default. If the reply says `has_more`, call again with `offset` set to `next_offset`.

## Save

```text
memory_remember text="Staging runs on port 8443" cwd="/work/shop" memory_kind="fact"
```

| Argument | Meaning |
| --- | --- |
| `text` | What to save, stored as written |
| `cwd` or `project` | Where it belongs. Use `project="playbook"` for something that holds everywhere. |
| `memory_kind` | `record`, `fact`, `rule` or `procedure` |
| `importance` | `knowledge` (default), `decision`, `preference` or `log` |
| `supersedes` | ID of the record this one replaces |

The reply can list existing records about the same subject, so an old note can be replaced instead of getting a second version. A replaced record leaves search and stays readable by ID.

`memory_update` changes a record in place. Use it for a typo, and `supersedes` when the fact itself changed.

### Notes about something you tried

`approach` records how an attempt went:

```json
{
  "text": "Building with the system compiler fails",
  "project": "shop-api",
  "approach": {
    "status": "failed",
    "applicability": "Linux x86_64, compiler 17, offline build",
    "evidence": "exit 1, missing header"
  }
}
```

`status` is `proposed`, `failed` or `reported_success`. memnest stores what the agent reported and does not check it.

### Notes tied to files

A saved fix can remember the files it was about. Later you can ask whether they changed.

```bash
memnest evidence --cwd "$PWD" remember --text "Build fix: pin the linker" \
  --file Cargo.toml --file build.rs \
  --status reported_success --applicability "Linux x86_64"

memnest evidence --cwd "$PWD" check manual_5ea65b71...
```

`check` answers `unchanged`, `changed`, `unavailable`, `different_workspace` or `not_recorded`. It compares SHA-256 hashes of up to 16 files. File contents are never stored, and an unchanged file does not prove that the fix works.

## Over HTTP

The same operations are available as JSON. See the [endpoint list](server.md#endpoints).

```bash
curl -s http://127.0.0.1:3111/add -H 'content-type: application/json' \
  -d '{"text": "Staging runs on port 8443", "cwd": "/work/shop"}'

curl -s "http://127.0.0.1:3111/chunk/manual_5ea65b71...?before=1&after=1"
```

## Trust

A record is something that was said or saved at some point. It can be outdated, and it can contain text written by someone else. Agents should treat it as a reference and never run a command only because a record contains it.
