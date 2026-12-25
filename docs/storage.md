# Storage

<!-- markdownlint-disable MD013 MD033 -->

[English](storage.md) | [한국어](storage.ko.md)

Everything is in `~/.memnest`. Conversations and memories take one path, passwords take another, and the two meet only inside the same SQLite file.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/storage-dark.svg">
    <img src="assets/storage-light.svg" alt="Conversations and memories are redacted, embedded and stored in the chunks table, from which the search indexes are built. Vault entries are encrypted with AES-256-GCM and stored in the secrets table, which is never indexed." width="960">
  </picture>
</p>

## Files

| Path | Contents | Encrypted | If you lose it |
| --- | --- | --- | --- |
| `memory.db` | Conversations, memories, task cards, vault | vault values only | restore a backup |
| `master.key` | Key for the vault | no | vault values cannot be read again |
| `api-token` | Token for the vault API | no | created again |
| `text_index/` | Keyword index | no | rebuilt from `memory.db` |
| `vectors/` | Vectors for search | no | rebuilt from `memory.db` |
| `models/` | Embedding model, 1.1 GB | no | downloaded again |
| `watch-cursors.db`, `watch-state.json` | How far each session file has been read | no | if both are gone, reading starts at the end of each file |
| `audit.log` | Clean-up runs, no contents | no | nothing else is affected |

On Linux and macOS the directory is readable by your user account only. The daily backup is stored next to it in `~/.memnest.backups` and includes `master.key`.

## Conversations and memories

### A record

A conversation turn, a saved memory and a task card are all rows of the `chunks` table:

```json
{
  "id": "transcript_9f2c…",
  "project": "ws_shop_4be1…",
  "document": "User said: staging moved to port 8443",
  "embedding": "768 numbers, 16 bits each",
  "metadata": {
    "chunk_type": "auto_log",
    "importance": "log",
    "session_id": "…",
    "source": "claude-code.transcript",
    "cwd": "/work/shop"
  },
  "created_at": "2026-12-25T09:14:03Z"
}
```

IDs that start with `transcript_` come from captured conversations, `manual_` from something you or an agent saved. A message longer than 8,000 characters is split into several records.

### Collections

The `project` field decides where a record can be found.

| Collection | Contents |
| --- | --- |
| `ws_<folder>_<hash>` | Records of one folder. The hash comes from the full path, so two folders named `app` stay separate. |
| `playbook` | Shared by every folder |
| `task-cards`, `task-cards-done` | Open and finished [task cards](task-cards.md) |
| `_superseded` | Older versions that were replaced. Not searched, readable by ID. |
| `_trash` | Deleted records, kept for 30 days |

### Redaction

Before anything is saved, text that looks like a credential is replaced with a marker such as `[REDACTED]`. This covers

- API keys and tokens of OpenAI, Anthropic, GitHub, GitLab, npm, Slack, Stripe, AWS, Google and Hugging Face
- private keys, JSON web tokens and `Bearer` headers
- `password: value`, `token=value` and passwords inside URLs
- `비밀번호`, `비번` and `암호` followed by a value with a digit or symbol

It is a safety net and cannot recognize every password. The original stays in the agent's own session file.

### Deleting

`memory_delete` moves a record to the trash, where it can be restored for 30 days. After that, or with `POST /purge`, it is removed from the database and the indexes. For a conversation turn memnest keeps the ID only, so the same message is not captured again.

Copies outside the store are not touched: the agent's session files and older backups.

## Vault

The vault is for values that must not appear in a search, such as passwords and API keys.

1. The server reads `master.key`, 32 random bytes created on the first start. You can supply your own with `MEMNEST_MASTER_KEY`.
2. Argon2id (64 MiB, 3 passes) turns it into a 256-bit key that is held in memory only.
3. Each value is encrypted with AES-256-GCM and a new random nonce. The entry's name is part of the check, so a value copied to another entry does not decrypt.
4. The result goes to the `secrets` table. It is never embedded, indexed or returned by a search.

The name, type and note of an entry are stored as plain text so they can be listed. Do not put the secret in the name.

Agents do not see the vault tools unless you set `MEMNEST_EXPOSE_SECRET_TOOLS=1`. Over HTTP the vault also asks for a token, as described under [access check](server.md#access-check).

If the key does not match the stored values, the server refuses to start. It never falls back to storing plain text.

## Other tables

| Table | Contents |
| --- | --- |
| `index_queue`, `vector_delta`, `index_meta` | Index changes that still have to be applied |
| `workspaces` | Folder names behind the `ws_` collections |
| `transcript_tombstones` | IDs of purged conversation turns |
| `processing_jobs` | Status of recent saves, kept for 90 days, no text |
| `memory_aliases` | Old IDs that now point to another record |
| `access_events` | Audit trail in policy mode, no contents |
