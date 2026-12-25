# Operations

<!-- markdownlint-disable MD013 -->

[English](operations.md) | [한국어](operations.ko.md)

Backups, clean-up and what to do when something does not work. Setup is covered in [installation](install.md), settings in [configuration](configuration.md).

## Daily backup

The server backs itself up once a day into `~/.memnest.backups`, compressed, and keeps the newest copy. A computer that was off gets its backup shortly after the server starts. The day changes at midnight UTC.

The previous copy is deleted only after the new one has been written and checked. If the new database is less than half the size of the old one, both are kept, so a store that was lost and started again empty does not replace the last good copy.

The copy is on the same disk and contains the key to the vault. For protection against a broken disk, make your own backup somewhere else.

## Backing up yourself

```bash
memnest --backup-dir /media/usb/memnest-2026-12-25
```

This works while the server is running. The target folder must not exist yet. Search indexes and the model are left out because they can be recreated.

## Restoring

Stop the service, restore, and start it again. On Linux:

```bash
systemctl --user stop memnest-watch memnest
memnest --restore-dir ~/.memnest.backups/daily-2026-12-25 --force
systemctl --user start memnest memnest-watch
```

`--force` replaces the current data. It does so only after the backup has been checked, and a damaged backup leaves your data untouched. The search indexes are rebuilt at the next start.

Restoring a daily backup needs version 0.8.0 or newer.

To move to another computer, back up on the old one, copy the folder and restore it on the new one.

## How long records are kept

| Record | Kept |
| --- | --- |
| Captured conversations | until you delete them |
| Saved memories and task cards | until you delete them |
| Trash | 30 days |
| Replaced versions | until you delete them |

Bring something back from the trash by its ID:

```bash
curl -s http://127.0.0.1:3111/restore -H 'content-type: application/json' \
  -d '{"ids": ["manual_..."]}'
```

To remove trashed records at once, send the same body to `/purge`. Neither command touches the agent's own session files or older backups.

## Conversations stored twice

Version 0.7.0 and earlier could store the same conversation twice. This counts the copies and changes nothing:

```bash
memnest dedupe
```

To move them to the trash:

```bash
systemctl --user stop memnest-watch memnest
memnest dedupe --apply
systemctl --user start memnest memnest-watch
```

Only copies that can be traced to the same original message are chosen, and one copy always stays. The command prints the name of a file you can send to `/restore` within 30 days to undo it.

## When something does not work

Start with `memnest status`. It shows the server, the time of the last captured message and the last backup.

| Problem | What to check |
| --- | --- |
| The service is not reachable | Read the [logs](install.md#what-the-installer-changes). Another program may be using port 3111. |
| A conversation is missing | The agent has to run on this machine as the same user. Conversations from before the installation have to be [imported](history-import.md). |
| Search does not find something that was said | It may belong to another folder. Ask the agent to search all projects, or run `memnest search --all <words>`. |
| `401` | The client does not send the token that the server expects. Set `MEMNEST_TOKEN` for both. |
| `vault key validation failed` | `master.key` does not match the stored vault. Put the original file back or restore a backup. |
| The store is locked by another process | A second memnest uses the same folder, often a client configured with `--mcp`. Point that client at `http://127.0.0.1:3111/mcp`. |
| The first search is slow | The model is being loaded, or downloaded if it is the very first time. |

`memnest status --diagnose` also checks the MCP connection without changing anything.

## Going back to an older version

Make a backup with `--backup-dir` first, because older versions cannot read the daily one. For versions before 0.6.1, also export the positions of the watcher before you replace the program:

```bash
systemctl --user stop memnest-watch
memnest watch-export > ~/watch-state.json && mv ~/watch-state.json ~/.memnest/watch-state.json
```
