# Team access

<!-- markdownlint-disable MD013 -->

[English](team-access.md) | [한국어](team-access.ko.md)

Several people or agents can share one server, each with their own token and their own projects. Skip this page if you use memnest alone.

## Set it up

1. Create a policy with a first administrator and a first member:

   ```bash
   python3 scripts/create-access-policy.py --out ~/memnest-policy \
     --read shop --write shop
   ```

   The new folder contains `policy.json`, which holds token hashes only, and `admin.env` and `client.env` with the tokens. The tokens are not printed.
2. Start the server with `MEMNEST_ACCESS_POLICY=~/memnest-policy/policy.json`.
3. Give each member their token. Clients send it as `MEMNEST_TOKEN`.

Restart the server after changing the policy. The server speaks plain HTTP, so put a reverse proxy with TLS in front of it before anyone connects from another machine.

## The policy file

```json
{
  "principals": [
    { "id": "admin", "token_sha256": "…", "admin": true },
    { "id": "mina", "token_sha256": "…",
      "read_projects": ["shop", "playbook"], "write_projects": ["shop"] }
  ],
  "retention_days": { "shop": 90 }
}
```

| Field | Meaning |
| --- | --- |
| `id` | Name used in the audit log |
| `token_sha256` | SHA-256 hash of the member's token |
| `admin` | May use the vault, the statistics and the audit log |
| `read_projects`, `write_projects` | Exact project names. Writing also needs read access. |
| `retention_days` | Delete records of a project after this many days, 1 to 3,650 |

## What members can see

A folder's own collection is named `ws_<folder>_<hash>`. An administrator can look up the exact names with `GET /stats` and list them in the policy.

Permissions apply to every operation, over HTTP and MCP alike. `project="all"` searches only the projects a member may read. Asking for the ID of a record in another project gives "not found".

## Audit log

`GET /audit` shows administrators the latest 200 events: who did what, when, and whether it was allowed. Search text, memory contents and tokens are not logged. If an event cannot be written, the request is refused.

## Retention

`retention_days` counts from the day a record was saved and also applies to pinned and important records. Expired records go to the trash first and are removed 30 days later. `MEMNEST_TRASH_RETENTION_DAYS` changes the 30 days, and an administrator can run the clean-up at once with `POST /retention`.

## Restricting models in pi

`MEMNEST_ALLOWED_MODEL_PROVIDERS` is a comma-separated list of providers that may read memory in pi. With any other model, searching, reading and opening task cards are blocked.

## Limits

- Anyone who can read the server's files can read all memories. Run agents you do not trust under another OS account.
- Once a store has been opened with a policy, it does not open without one. This prevents someone from removing the setting to get around it.
- Text that a member has already received is out of the server's control.
- There is no single sign-on.
