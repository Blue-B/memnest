# Importing past conversations

<!-- markdownlint-disable MD013 -->

[English](history-import.md) | [한국어](history-import.ko.md)

The watcher starts at the end of session files that already exist when it first runs. Conversations from before that are on your disk but not in memnest. You can search them in place or import them.

## Search without importing

```bash
memnest search --all event_id
```

This reads the session files directly. It matches words only and changes nothing.

## Import

Imported conversations can be found by meaning, like everything captured later. Look at a preview first:

```bash
memnest watch --path ~/.claude/projects --backfill --once --dry-run
```

If the numbers look right, run it without `--dry-run`:

```bash
memnest watch --path ~/.claude/projects --backfill --once
```

`--path` takes a file or a folder and can be repeated. Use the original location of the files, as an absolute path. The service has to be running, and a large history takes a while because every message is embedded.

| Agent | Session files |
| --- | --- |
| Claude Code | `~/.claude/projects` |
| Codex | `~/.codex/sessions` |
| pi | `~/.pi/agent/sessions` |

## The report

| Field | Meaning |
| --- | --- |
| `eligible_turns`, `eligible_chunks` | Messages in the files that can be imported. The preview does not check which ones are already stored. |
| `new_chunks` | Records added by this run |
| `skipped_chunks` | Records that were already there, or that you deleted earlier |

Running an import twice is safe. Messages that are already stored are skipped, and messages you deleted do not come back. If a run stops halfway, start it again.

## Good to know

- Only visible messages are imported, without reasoning, tool output or images.
- Records keep the date of the conversation. Version 0.8.1 and older used the date of the import.
- Import a file from where the agent wrote it. A copy in another place counts as a different conversation and is stored a second time.
- The running watcher is not affected.
