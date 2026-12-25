# memnest

<!-- markdownlint-disable MD013 MD033 -->

<img src="docs/logo.png" alt="memnest logo" width="220">

[English](README.md) | [한국어](README.ko.md)

Last week you fixed a duplicate charge in Claude Code. Today you're in Codex. Search for `event_id` to see the fix and the instruction you left, in the original conversations.

![Searching sample Claude Code, Codex and pi transcripts in the terminal](docs/search-demo.gif)

Memnest reads the session files already on your machine. For ongoing work, save a task card with your decisions and instructions, then reopen it in another agent.

[![Latest release](https://img.shields.io/github/v/release/Blue-B/memnest?label=release)](https://github.com/Blue-B/memnest/releases/latest)
[![npm: pi-memnest](https://img.shields.io/npm/v/pi-memnest?label=npm%20pi-memnest&color=cb3837)](https://www.npmjs.com/package/pi-memnest)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)

## Search without the service

Search needs only the binary. Download it from the [latest release](https://github.com/Blue-B/memnest/releases/latest), unpack it, and try the built-in sample:

```bash
./memnest search --demo
```

Once `memnest` is on your PATH, run it from your project directory:

```bash
memnest search                     # Count local JSONL files, without importing them
memnest search event_id            # This folder's Claude Code, Codex and pi conversations
memnest search --all webhook retry # Both words in one turn, across folders
memnest search --path ./logs 8443  # Search only the selected files or directories
```

The default search scans files on each run. It needs no service, model or API key. It shows matching text and the source file and line. These are the host's original logs, so they can still contain text you deleted from Memnest. Use `memnest search --saved "duplicate charge"` for hybrid search in the running local service instead. Only saved or [imported](docs/history-import.md) records are available there.

## Install the shared service

```bash
curl -fsSL https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.sh | bash
```

On Windows, in PowerShell (no administrator rights needed):

```powershell
irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1 | iex
```

This starts the server and the conversation watcher, and connects the Claude Code, Codex, and Cursor setups it finds. Existing configuration is backed up first, and the restore command is printed. Codex runs the new hooks after you trust them once with `/hooks`.

Needs macOS on Apple Silicon, Linux with systemd (x86_64 with glibc 2.35+, Arm64 with glibc 2.39+), or 64-bit x86 Windows 10/11, and Python 3. On Windows, Python is only used to connect clients ([details](docs/operations.md#windows)). The service downloads an embedding model of about 1.1 GB on its first write or search. Offline transcript search does not.

- pi: `pi install npm:pi-memnest@0.8.0`, then check with `/memnest`.
- Other MCP clients: connect to `http://127.0.0.1:3111/mcp` ([examples](adapters/README.md)).

## Use it

Ask in plain words. Your AI picks the tool.

| You say | What happens |
|---|---|
| "Why did we switch task managers? Find the discussion behind that decision." | `memory_search` finds the records, `memory_get` opens the original, and the answer cites source IDs you can check |
| "Remember this: we deploy from the release branch only, never on Fridays." | `memory_remember` saves it as written. Any connected AI can find it later |
| "That is outdated, the staging port is 8443 now. Update the memory." | `memory_update` replaces it and keeps the earlier version in history |
| "Search all projects for the payment webhook decision." | Search normally covers the current folder's workspace and the shared `playbook`; this one covers everything |
| "Make a task card for this migration." Next day: "Continue the migration card." | `task_card` saves the plan and your own words, and the next session opens it |

A search result is the stored text with its project, score and ID:

```text
[1] project=shop-api score=0.2531 id=manual_5ea65b71... doc_len=96
    Deploy from the release branch only, never on Fridays. Decided 2026-10-02 after the Friday rollback.
hint: stronger matches exist outside this workspace scope: billing (2). Search again with project="billing" (or project="all").
```

The `hint` line appears when another project holds clearly better matches than the folder you are in. It names the project and a count, never the text.

Tools: `memory_search`, `memory_get`, `memory_remember`, `memory_update`, `memory_delete`, `task_card`.

[![One client saves a decision, a separate client retrieves the same record](docs/demo-result.png)](docs/demo.md)

## How it works

```text
 Claude Code      Codex      Cursor      pi        ChatGPT, Claude, Grok (web)
   MCP + hook   MCP + hook    MCP     extension    read-only gateway (optional)
       |            |          |          |                    |
       +------------+----------+----------+--------------------+
                                |
                 memnest server (one Rust binary, 127.0.0.1:3111)
                   save       text stored as written, embedded locally
                   search     keyword (BM25) + vector, fused and ranked
                   hooks      task cards for ongoing work
                   task cards, vault
                                |
                 ~/.memnest
                   memory.db    SQLite, the source of truth
                   text_index   keyword index (Tantivy)
                   vectors      vector index
                   models       multilingual-e5-base, runs on the CPU
                   master.key   key for the vault (AES-256-GCM)

 memnest watch: reads the session files of Claude Code, Codex and pi
                and stores each visible turn through the same server
```

1. **Save.** A memory is stored exactly as it was written. Nothing rewrites or summarizes it. A small local model turns the text into numbers (an embedding) so it can be found by meaning later.
2. **Search.** Two searches run on the same question: keyword search finds the same words (file names, numbers, exact terms), vector search finds the same meaning in different words. The two rankings are merged, memories you saved on purpose rank above raw conversation turns, older ones rank lower, and near-duplicates are thinned out. Three results come back by default, each with an ID.
3. **Scope.** Each folder you work in is its own workspace. `playbook` is shared by all of them. Credentials go to the encrypted vault and never appear in search.

No language model runs in any of these steps, which is why saving and searching need no API key. Design reasons: [design decisions](docs/design-decisions.md). How search ranks and what it was measured on: [benchmarks](docs/benchmarks.md).

## Task cards

For work that runs over several days. Your AI writes the card, Memnest adds your own messages to it word for word, and the next session opens the card and continues. In a replay of a real five-day pi session, the reply read 174K context tokens instead of 321K. Your stated policy was respected in 3 of 3 blind-graded runs with the card, against 0 of 3 without it. A card does not force the model to follow it. [How it works and limits](docs/task-cards.md)

In pi, `/relay` hands over in one step: the model saves the card, and a new session opens in the same window with only that card. It is a shortcut for saving the card, typing `/new`, and opening the card again.

## Commands in pi

Type these in pi to look at memnest yourself. They run without the model and add nothing to its context.

| Command | What it does |
|---|---|
| `/memnest` | Service health, number of memories, task cards, and which card this session records into |
| `/memnest-cards` | Task cards, newest first. Pick one to read it, open or close it in this session, or mark it done |
| `/memnest-search <question>` | The same search your AI runs, up to 10 results. Pick one to read it in full. Start with `project:<name>` or `project:all` to change the scope |
| `/memnest-recent` | The 20 newest memories that were saved on purpose (not conversation turns) |
| `/memnest-review` | Goes through saved rules and preferences, longest unconfirmed first. For each: keep, delete (to the trash, restorable for 30 days), skip, or stop |

`/memnest-review` is there because memnest cannot tell whether an old rule still holds; you can.

## Also included

Conversation capture (`memnest watch`), [history import](docs/history-import.md), [code evidence](docs/code-evidence.md), an encrypted vault for credentials, [team access](docs/team-access.md), and [web connectors](docs/web-connectors.md) for ChatGPT, Claude, and Grok. Since v0.7.0 the built-in hooks bring back task cards only. Agents search other memories explicitly.

## Limits

- Search can miss a record, and it cannot tell whether an old decision still holds. When your AI saves a memory, the reply lists existing memories that may cover the same subject, so it can replace the old one instead of adding a second copy. On two public test sets, measured without any language model, the conversation that holds the answer is among the first 5 results for 98% of questions (LongMemEval-S, all 470 questions that have an answer, measured on 0.6.0; released 0.5.1: 95%), and the exact line that holds the answer is among the first 10 for 79% (LoCoMo, 0.8.0; 0.5.1: 70%). These count whether the memory was found, not whether the AI then answered correctly. [What was tested and how to read it](docs/benchmarks.md)
- Capture keeps visible conversation text only: no reasoning, tool output, or images.
- Memories your AI reads are sent to its provider. Regular memories are not encrypted, so do not expose port 3111 to the internet; a web connector URL works like a password.
- The service keeps one daily backup in `~/.memnest.backups`. It contains the vault key and sits on the same disk, so it does not cover a disk failure. [Backup and restore](docs/operations.md#backup-and-restore)
- Deleted records stay in trash for 30 days, and backups may keep copies. See [security](SECURITY.md).

## More

[Operations, upgrades, and backups](docs/operations.md), [changelog](core/CHANGELOG.md), [contributing](CONTRIBUTING.md)

## License

MIT © Blue-B
