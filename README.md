<!-- markdownlint-disable MD013 MD033 MD041 -->

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.png">
    <img src="docs/assets/logo-light.png" alt="memnest" width="340">
  </picture>
</p>

<p align="center">Local memory shared by your coding agents</p>

<p align="center">
  <a href="https://github.com/Blue-B/memnest/releases/latest"><img src="https://img.shields.io/github/v/release/Blue-B/memnest?label=release" alt="Latest release"></a>
  <a href="https://github.com/Blue-B/memnest/actions/workflows/core-ci.yml"><img src="https://github.com/Blue-B/memnest/actions/workflows/core-ci.yml/badge.svg?branch=main" alt="Core CI"></a>
  <a href="https://www.npmjs.com/package/pi-memnest"><img src="https://img.shields.io/npm/v/pi-memnest?label=pi-memnest" alt="npm: pi-memnest"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Blue-B/memnest" alt="License: MIT"></a>
</p>

<p align="center"><b>English</b> | <a href="README.ko.md">한국어</a></p>

memnest records your Claude Code, Codex and pi conversations on your own machine and lets any of those agents search them. Ask why something was decided, and the agent answers from the discussion itself, even if it took place in another tool weeks ago.

<p align="center">
  <img src="docs/assets/session.png" alt="Claude Code is asked why automatic recall was removed from memnest, calls memnest, and answers with the reason and the date of the decision" width="820">
  <br>
  <sub>A real session. Claude Code explains a decision that was made in pi two weeks earlier.</sub>
</p>

It runs as a single Rust binary next to a SQLite file. You need no account or API key, and your history is never summarized or rewritten.

## Install

macOS (Apple Silicon) and Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.sh | bash
```

Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1 | iex
```

The installer starts the service and connects Claude Code, Codex and Cursor. It backs up every config file before changing it. Codex asks you to trust the new hooks once, through `/hooks`.

For pi, add the extension:

```bash
pi install npm:pi-memnest@0.8.0
```

The first search downloads an embedding model of about 1.1 GB. See [installation](docs/install.md) for requirements, upgrades and other setups.

## Use it

Talk to your agent as you normally would.

> Why did we move off Jest? Find the discussion.
>
> Remember that we never deploy on Fridays.
>
> The staging port is 8443 now. Fix the old note.

The agent picks the tool: `memory_search`, `memory_get`, `memory_remember`, `memory_update` or `memory_delete`. Every result has the ID of the record it came from, so you can ask for the original.

A search covers the folder you are working in plus a shared collection called `playbook`. Say "search all projects" to go wider.

### Task cards

For work that takes days, ask for a task card. The agent writes down the plan and its state, and memnest adds your own messages word for word. The next day, "continue the migration card" picks the work up in a new session or in a different agent. [How task cards work](docs/task-cards.md)

### From the terminal

`memnest search` reads the transcript files directly and works without the service or the model.

```bash
memnest search webhook retry        # conversations from this folder
memnest search --all webhook retry  # every folder
```

## Supported agents

| | Records conversations | Memory tools | Task cards |
| --- | :---: | :---: | :---: |
| Claude Code | yes | yes | yes |
| Codex | yes | yes | yes |
| pi | yes | yes | yes |
| Cursor and other MCP clients | no | yes | when asked |
| ChatGPT, Claude and Grok on the web | no | read-only, through a [gateway](docs/web-connectors.md) | no |

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture-dark.svg">
    <img src="docs/assets/architecture-light.svg" alt="Agents reach the memnest server over MCP or HTTP, memnest watch sends it new messages, and everything is stored in ~/.memnest" width="960">
  </picture>
</p>

`memnest watch` follows the session files your agents already write and stores the visible messages, without reasoning or tool output. Each message is kept as it was written and indexed twice, by keyword and by meaning, so a search can find an exact port number as well as a paraphrase.

The [architecture](docs/architecture.md) page is the overview. [Search](docs/search.md) explains embeddings, kNN and BM25, [server](docs/server.md) covers protocols and access, and [storage](docs/storage.md) shows where everything is kept and how the vault is encrypted.

On LongMemEval-S, the conversation holding the answer was among the first five results for 98% of the questions (version 0.6.0). The [benchmarks](docs/benchmarks.md) page has the method and its limits.

## Privacy

Your data stays in `~/.memnest`, and the server listens on `127.0.0.1` unless you configure otherwise. Whatever an agent reads from memory goes to that agent's model provider, like any file it opens. Memories are stored unencrypted, so keep passwords and tokens in the built-in encrypted vault. One daily backup is kept in `~/.memnest.backups`. [Security](SECURITY.md)

## Documentation

- [Installation](docs/install.md) and [configuration](docs/configuration.md)
- [Task cards](docs/task-cards.md)
- [Importing past conversations](docs/history-import.md)
- [Backup, clean-up and troubleshooting](docs/operations.md)
- [Memory tools](docs/tools.md) for agents and scripts
- [Architecture](docs/architecture.md)

[All documents](docs/README.md), including web connectors, team access and the changelog

## Contributing

Bug reports and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) lists the checks to run first.

## License

[MIT](LICENSE)
