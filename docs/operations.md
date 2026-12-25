# Operations guide

<!-- markdownlint-disable MD013 -->

[English](operations.md) | [한국어](operations.ko.md)

Running memnest as a real service: requirements, install, retention, recovery, backup, and the checks to run before you change anything.

For what memnest is and how to connect an agent, start at the [README](../README.md).

## Requirements

Core v0.8.0 provides Linux x86_64 and Arm64 binaries, an Apple Silicon macOS binary and a 64-bit x86 Windows binary, which need neither Git nor Rust. Its integrated setup requires Python 3; on Python 3.10 it leaves an existing Codex `config.toml` unchanged because validating it needs Python 3.11. Building from source also needs Git and a Rust toolchain with Rust 1.89 or newer. The first embedding operation needs internet access to download the configured model. Intel Macs have no prebuilt onnxruntime and need a source build.

Linux setup requires `systemctl` and `systemd-analyze` from systemd. The latter is used read-only to inspect user or system unit search paths before an upgrade. The optional package under `pi-extension/` lists its own runtime requirements in its package README.

## Run as a service

Build the release binary first:

```bash
cd core
cargo build --release
```

### One-command setup

For the v0.8.0 Linux release, download and review the installer before running it:

```bash
installer="$(mktemp)"
curl -fsSL https://raw.githubusercontent.com/Blue-B/memnest/v0.8.0/core/scripts/install.sh \
  -o "$installer"
VERSION=v0.8.0 bash "$installer" --user
```

From a source checkout, run this from `core/` after building:

```bash
scripts/setup.sh --user --bin target/release/memnest
```

The downloader still recognizes the older v0.2.1 archive layout, but refuses to run that legacy installer over an existing service or with `--autocontext` (which only older releases accept).

User-mode setup installs and starts the server and conversation watcher; setup detects Claude Code, Codex, Cursor, and pi, and merges the supported MCP entries. Setup also adds the [task card](task-cards.md) hooks: `memnest hook` on `SessionStart` and `UserPromptSubmit` in `~/.claude/settings.json` and `~/.codex/hooks.json`, and it lets Codex call `task_card` without an approval prompt. Codex runs a new hook only after you trust it, so open Codex and run `/hooks` once. Existing Memnest client entries are left unchanged. Every changed client file is first copied byte-for-byte to a private timestamped directory. That directory contains the manifest and its own restore script, so uninstalling the service does not remove the rollback tool. A newly created file gets an `ABSENT` marker. Setup finishes by remembering, searching for, and trashing a unique scratch memory. The first round trip can download the embedding model.

For an existing installation, `python3 ~/.local/share/memnest/scripts/setup-clients.py` adds the task card hooks without reinstalling the service. Automatic memory recall was removed in 0.7.0: the hook now answers with task cards only, `--no-recall` and `--autocontext` are still accepted and ignored, and pi's `MEMNEST_AUTOCONTEXT_*` settings no longer do anything. Existing hook entries keep working without changes.

Setup prints an exact restore command using the timestamped directory. Restore first checks the post-setup SHA-256 for every client file and refuses to overwrite later user or client changes. Review conflicting files before using `--force-restore`, which intentionally replaces those changes with the pre-setup copies.

```bash
python3 ~/.memnest/setup-backups/<timestamp>/setup-clients.py \
  --restore ~/.memnest/setup-backups/<timestamp>/manifest.json
```

On Linux this uses systemd and stores user data in `~/.memnest`. Use `--system` for `/var/lib/memnest`; system mode intentionally does not run a root transcript watcher, so capture must be run by the desktop user. The system unit runs as root with `ProtectSystem=strict` and an owner-only state directory; it does not use `DynamicUser=yes`, because the writer lock sits beside the state directory (`/var/lib/.memnest.writer.lock`) and an existing root-owned `/var/lib/memnest` was not shown to keep working with it. The macOS implementation targets `io.memnest.service` and `io.memnest.watch` in `~/Library/LaunchAgents`, with logs in `~/Library/Logs/Memnest`. CI installs, reinstalls, restarts and removes it on a GitHub-hosted macOS 15 runner; it has not been checked on a personal Mac.

The lower-level Linux installer remains available:

```bash
scripts/preflight-linux.sh --user --bin target/release/memnest
scripts/install-linux.sh --user --bin target/release/memnest
```

### Linux service upgrades

The source installer keeps the existing server and watcher units instead of replacing them with templates. For a supported packaged layout, custom `Environment=` entries, logging, permissions, and other directives remain intact. When `MEMNEST_HOST` and `MEMNEST_PORT` are omitted, setup reads the installed endpoint and uses it for service probes, new client entries, and the scratch round trip. Existing client entries are deliberately not rewritten; if you intentionally change the endpoint, update those entries separately.

To explicitly change a supported endpoint assignment, pass the value to setup, for example `MEMNEST_PORT=3222 scripts/setup.sh --user --bin target/release/memnest`. Before modifying a unit, the installer writes a private `*.backup.*` copy beside it and prints the exact restore command. Unchanged units are not rewritten. System-mode staging uses a unique private temporary directory, not a shared `/tmp/memnest.service` file.

This is not a general systemd configuration editor. It requires the packaged `ExecStart` and standalone, unquoted `Environment=MEMNEST_HOST=...` / `Environment=MEMNEST_PORT=...` assignments. It stops before changes for custom commands, external environment files, ambiguous endpoint assignments, conflicting watcher ports, symlink units, or detected drop-ins. Packaged setup supports IPv4 loopback (`127.0.0.1` or `localhost`); other binds need manual configuration. These refusals preserve existing settings rather than silently resetting them.

For an unsupported customization, back up the database and service configuration, stop the relevant service, and replace only the binary at the path in your reviewed `ExecStart`. Leave the units and drop-ins intact, restart the service, then check its actual endpoint. Do not remove custom configuration just to make setup proceed. To roll back an intentional unit change, stop the affected services, run the printed restore commands for both changed units, reload systemd, and restart them. Unit backups do not replace a backup of the previous binary and database.

`python3 core/scripts/test-install-linux.py` checks user/system file effects and setup endpoint agreement in disposable paths. Its service manager, privilege command, and HTTP probe are test doubles, not a native system-level installation.

### Rollback and uninstall

Restore client configuration before using `--remove-data`, because setup manifests live under the data directory. Uninstall keeps memories, logs, and config backups by default:

```bash
~/.local/share/memnest/scripts/uninstall-linux.sh --user # Linux
~/.local/share/memnest/scripts/uninstall-macos.sh         # macOS
```

Pass `--remove-data` only when the retained store, its daily backup and setup backups should be permanently deleted. Uninstall does not guess which shared client entries the user still wants; use the exact manifest restore command first to roll those back.

Validate an installed macOS service with `scripts/validate-installed-macos.sh`. Core CI runs install, reinstall, validation with restart, and `--remove-data` removal on a GitHub-hosted macOS 15 runner. Login persistence across a reboot is not tested. The archive is not signed or notarized: `curl` downloads are not quarantined, but an archive downloaded through a browser may need Gatekeeper approval.

### WSL

Run the PowerShell installer from the repository root and point `RepoPath` at the `core` directory inside the WSL distribution:

```powershell
.\core\scripts\install-wsl.ps1 -Distro Ubuntu-24.04 -RepoPath /home/<user>/memnest/core
```

The script installs the Linux user service and registers a Windows logon task that starts it.

Inside WSL, `memnest watch` reads transcripts under the WSL home directory. For Claude Code or Codex running on the Windows side, pass the path, for example `memnest watch --path /mnt/c/Users/<you>/.claude/projects`. The watcher polls every five seconds, so `/mnt/c` paths should work, but this has not been tested.

### Windows

Native Windows needs 64-bit x86 Windows 10 or 11 and the Microsoft Visual C++ Redistributable (x64), which most machines already have; the installer stops with the download link when it is missing. There is no ARM64 archive. The first release with a Windows archive is v0.6.0.

```powershell
irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1 | iex
```

The script downloads `memnest-<version>-x86_64-pc-windows-msvc.zip` from the GitHub release, checks its SHA-256, and runs `scripts\install-windows.ps1` from it. Nothing needs administrator rights and no Windows service is created:

- `memnest.exe`, the uninstall, validation and support scripts, and logs go to `%LOCALAPPDATA%\memnest`; its `bin` folder is added to your user `PATH`.
- Memories stay in `%USERPROFILE%\.memnest`, the same default the binary uses.
- Two scheduled tasks start at logon and run as you: `Memnest` (the server on `127.0.0.1:3111`) and `Memnest Watch` (conversation capture). Both run without a window. Task Scheduler starts a stopped one again within five minutes.
- `Memnest Watch` follows `%USERPROFILE%\.claude\projects`, `%USERPROFILE%\.pi\agent\sessions` and `%USERPROFILE%\.codex\sessions`. Pass `-WatchPath` to follow other folders instead.
- With Python 3 on `PATH`, detected Claude Code, Codex and Cursor configurations are merged exactly as on Linux, with the same backup and restore command. Without Python the installer prints the MCP endpoint and the hook command to add by hand.

To pass options, run the downloaded script as a block. `-Port`, `-InstallDir`, `-DataDir`, `-TaskName`, `-WatchPath`, `-NoClients`, `-NoVerify` and `-NoPath` are forwarded to `install-windows.ps1`; `$env:MEMNEST_VERSION` selects a release tag.

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1))) -Port 3222 -NoPath
```

From a source checkout, build `core` and run `.\core\scripts\install-windows.ps1 -BinPath .\core\target\release\memnest.exe`. `preflight-windows.ps1` checks the prerequisites without changing anything.

**WSL or native, not both on one port.** WSL 2 forwards `localhost`, so a Memnest inside WSL and a native one cannot both listen on 3111, and clients on either side would reach whichever started first. The installer refuses a port that already answers. Choose one, or give the native install another port with `-Port` and point the Windows clients at it. They are separate stores; move memories with `memnest --backup-dir <folder>` on one side and `memnest --restore-dir <folder>` on the other.

Validate, collect diagnostics, or remove the install with the copies under `%LOCALAPPDATA%\memnest\scripts`. Script files need a per-process policy bypass on a default Windows; nothing machine-wide is changed.

```powershell
powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\memnest\scripts\validate-installed-windows.ps1"
powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\memnest\scripts\support-bundle-windows.ps1"
powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\memnest\scripts\uninstall-windows.ps1"
```

Uninstall removes both tasks, the `PATH` entry and `%LOCALAPPDATA%\memnest`. It keeps `%USERPROFILE%\.memnest` and the daily backup beside it unless you pass `-RemoveData`. Restore client configuration first, as on Linux. Logs are `%LOCALAPPDATA%\memnest\logs\server.log` and `watch.log`; by default only errors are written.

Earlier versions of `install-windows.ps1` registered an elevated WinSW service with data in `%ProgramData%\Memnest`. That mode is gone, because a service account cannot read your transcripts. If you used it, back up with `memnest --data-dir "$env:ProgramData\Memnest\data" --backup-dir <folder>`, stop and uninstall the service from an elevated prompt (`%ProgramData%\Memnest\app\memnest-service.exe stop`, then `uninstall`), install as above, and run `memnest --restore-dir <folder>` while the `Memnest` task is stopped.

Not covered: the archive is not code-signed, so SmartScreen or antivirus may ask about `memnest.exe`. Automatic start has been exercised by starting the tasks, not by an actual logoff and logon. A workspace is identified by the path a client reports, and only the drive letter is case-normalized, so `C:\Work\App` and `C:\work\app` are separate workspaces.

Uninstallers for each layout are in `core/scripts/`.

## Retention and recovery

Retention depends on memory type and importance:

- manual and consolidated memories do not expire automatically
- knowledge, decision, and preference memories do not expire automatically
- new transcript AutoLog records with `.transcript` source and event identity do not expire automatically
- legacy AutoLog records keep the configurable 30-day default (`MEMNEST_TTL_AUTOLOG_DAYS`)
- filtered records expire after 7 days
- pinned memories are excluded from automatic retention and from normal prune requests

Expired and manually deleted memories move to `_trash` first, where search does not return them. Restore by id while they are still there:

```bash
curl -s http://127.0.0.1:3111/restore \
  -H 'content-type: application/json' \
  -d '{"ids":["manual_..."]}'
```

To look at saved memories without searching, `POST /recent` lists them (`{"project":"all","rules_only":true,"oldest_first":true,"limit":20}`; `project` or `cwd` picks the scope as in `/search`; manual memories only, never the trash, task cards or sensitive records), and `POST /reviewed {"id":"manual_..."}` records that you confirmed one still holds. The pi extension's `/memnest-recent` and `/memnest-review` use them.

Trash defaults to a 30-day recovery window; `MEMNEST_TRASH_RETENTION_DAYS` accepts 0 to 3650. Plaintext archive copies are off by default; `MEMNEST_ARCHIVE=1` explicitly enables them. Existing archive files are not removed by changing the setting. `POST /purge` permanently removes already-trashed records from serving storage/indexes, not every external or physical copy.

Optional [team access policies](team-access.md) add named project grants, access audit and project maximum-age retention, which overrides pinned/type exemptions for the configured project. Administrators can trigger lifecycle checks with `POST /retention`. Leave these opt-in during a personal-store upgrade unless you have prepared the policy and client credentials.

Preview a cleanup without changing data:

```bash
curl -s http://127.0.0.1:3111/prune \
  -H 'content-type: application/json' \
  -d '{"project":"root","older_than_days":30,"dry_run":true}'
```

Real prune and lifecycle operations append records to `<data-dir>/audit.log`. `/health` reports the latest lifecycle run. `/stats` reports collection sizes, age buckets, disk use, and cleanup recommendations.

### Conversation turns stored twice

Version 0.7.0 and earlier could store a turn again after its transcript file was rewritten, and could store Claude Code's copy of a pi conversation next to the original. `memnest dedupe` counts those copies and changes nothing. To move them to the trash, stop the service and the watcher first:

```bash
memnest --data-dir ~/.memnest dedupe --apply
```

A turn counts as a copy only when its origin shows it, so something you said twice stays. The command prints the file to send to `/restore` if you want the copies back while they are in the trash.

## Monitoring

`memnest status` reports the server address, the conversation watcher's heartbeat, and the last successful transcript write. A missing or stale heartbeat is printed as a warning even when the memory server itself is reachable.

`/stats` reports search latency from counters kept in process memory: how many searches ran since startup, the average, and the slowest one. Restarting the service resets them.

No query text is recorded. A slow search shows up as a number without leaving a copy of what was asked, and past conversation stays searchable through `memnest watch` transcripts instead.

Processing jobs that were queued or running when the service stopped are marked failed on the next startup, so interrupted work is visible instead of appearing active forever.

## Workspace scope and index recovery

When a client supplies `cwd`, memnest derives a non-reversible public workspace ID from the normalized absolute path. That workspace searches its own rows plus `playbook`. `project=all` is still the only implicit-scope bypass. Existing basename collections are included only while the basename belongs to one registered workspace; an ambiguous alias is disabled rather than guessed.

SQLite is authoritative. Every chunk insert, update, replacement, trash move, restore, and hard delete writes an `index_queue` row in the same transaction. After the text index commits, SQLite atomically records which IDs differ from the HNSW checkpoint and acknowledges their queue generations. On restart these IDs are replayed from SQLite; periodic and graceful-shutdown checkpoints consolidate them. An older binary rebuilds from SQLite if it encounters unapplied checkpoint changes. Pending work, missing files, an old index schema, or a corrupt HNSW sidecar triggers a complete rebuild from all SQLite rows without a row-count cap. Index directories are staged beside the live directory and then renamed. Only one process may own a data directory for writing.

## Backup and restore

A backup may run while the service is active. The CLI uses SQLite `VACUUM INTO` for a consistent database snapshot, copies durable auxiliary files, omits rebuildable indexes and the model cache, then validates SQLite and encrypted vault rows before renaming the staged directory into place.

```bash
memnest --data-dir ~/.memnest --backup-dir ~/memnest-backup
```

Stop the service before restore. Restore rejects source and target paths that overlap. It builds and validates a temporary sibling first, then swaps directories. `--force` permits replacing a non-empty target but never deletes that target before the staged copy passes validation.

```bash
memnest --data-dir ~/.memnest --restore-dir ~/memnest-backup --force
```

The backup includes `master.key`, so anyone who can read the backup can decrypt the vault. Store the backup like a password; the command prints a reminder. Keep a second protected copy of that key as well.

### Daily backup

The service also backs itself up once per UTC day, into `<data-dir>.backups/daily-YYYY-MM-DD` next to the data directory (`~/.memnest.backups` by default). It checks when it starts and then every hour, so a computer that was off gets its backup soon after the service starts. The database inside is compressed (`memory.db.zst`).

Only the newest backup is kept. The previous one is removed after the new one has been written and checked. It stays if the new database is less than half its size, because a lost store that restarted empty would otherwise replace the last good copy. When a backup fails, for example for lack of disk space, the previous one stays and `memnest status` says so.

Stop the service and restore it like any other backup:

```bash
memnest --data-dir ~/.memnest --restore-dir ~/.memnest.backups/daily-YYYY-MM-DD --force
```

Version 0.7.0 and earlier cannot restore it. It contains `master.key` and is on the same disk, so use `--backup-dir` with another disk to cover a disk failure. A purged memory can remain in it until the next day's backup.

New vault rows use `$enc2$` ciphertext whose AES-GCM associated data includes the secret key or server name. Moving ciphertext to another row therefore fails decryption. Existing `$enc$` rows use the compatibility decrypt path and remain readable until rewritten. Model-facing secret tools are hidden unless `MEMNEST_EXPOSE_SECRET_TOOLS=1`.

The HTTP vault API (`/secrets` and `/secrets/{key}`) always needs a bearer token. With `MEMNEST_TOKEN` or an access policy, that is the token you already use (an administrator's in policy mode). With neither, it is the per-install token the service writes to `<data-dir>/api-token` (mode 0600) at first start:

```bash
curl -H "Authorization: Bearer $(cat ~/.memnest/api-token)" http://127.0.0.1:3111/secrets
```

Secret tools called through `POST /mcp` follow the same rule, so an MCP client that connects over HTTP has to send that header to see and use them. Stdio MCP (`--mcp`) needs no token. The pi extension reads the file itself and sends the token only to a loopback `MEMNEST_URL`. Memory routes are unchanged and need no token on loopback.

On Unix the process sets umask 077 and makes the data directory mode 0700 on every start, so the store, indexes, backups and watcher state are readable by their owner only.

## CLI reference

```bash
memnest status                                   # service state and endpoint URL
memnest --data-dir ~/.memnest                    # HTTP API and MCP over POST /mcp
memnest --mcp --data-dir ~/.memnest              # stdio MCP server
memnest hook                                     # answer a host prompt hook with task cards
memnest watch                                    # follow session transcripts and store new turns
memnest search <words>                           # search transcript files; no service or model
memnest dedupe                                   # count conversation turns stored twice
memnest --doctor --data-dir ~/.memnest           # environment and store checks
memnest --warmup-embedding --data-dir ~/.memnest # download the model ahead of first use
memnest --help
```

Common options: `--host`, `--port`, `--data-dir`, `--backup-dir`, `--restore-dir`, `--import-jsonl`.

`hook` reads a host's hook payload on stdin and writes the reply on stdout, choosing the shape from the payload unless `--format` pins it. It never blocks a prompt: an unreachable service means no output and exit 0. `watch` is the single automatic capture path for Claude Code, pi, and Codex transcripts. It stores changed file positions transactionally in `watch-cursors.db`; `watch-state.json` holds liveness and format information. A v1/v2 JSON snapshot is imported on first start. Offline downgrade: stop the watcher, use the **new** binary's `memnest --data-dir DIR watch-export` to write portable JSON to a separate private file, verify success, then replace `DIR/watch-state.json` with that file before starting the old watcher. Keep the database; re-upgrading imports that snapshot. Files it has not seen before are followed from their end at startup unless `--backfill` asks for existing history; a conversation that begins while it runs is read from its first message. It advances only after storage succeeds or an idempotent retry is confirmed. Both talk to the service over HTTP and take `--url`, falling back to `MEMNEST_URL`.

For previously tracked history, use `memnest watch --path /absolute/original/session.jsonl --backfill --once --dry-run` to preview, then remove `--dry-run` to import. This explicit replay ignores but never changes live watch cursors, processes complete history across bounded read batches, and reports new versus skipped chunks. A failed import exits nonzero; retrying the same original source uses existing deduplication and deletion tombstones. Preview counts eligible text, not DB omissions. See [history import](history-import.md) for the validation plan and identity limitations.

`--viewer-port` is deprecated. Every endpoint is served on `--port`.

## Configuration

| Variable | Effect |
| --- | --- |
| `MEMNEST_DATA_DIR` | Data directory, same as `--data-dir` |
| `MEMNEST_TOKEN` | Required for a non-local bind; clients send `Authorization: Bearer <token>`. `memnest hook`, `memnest watch` and the pi extension send it only to a loopback or `https` URL |
| `MEMNEST_EMBED_MODEL` | Embedding model, defaults to `intfloat/multilingual-e5-base` |
| `MEMNEST_EMBED_DIM` | Embedding dimension, defaults to 768 |
| `MEMNEST_EMBED_IDLE_UNLOAD_SECS` | Seconds without an embedding request before the model is released from memory, defaults to 900; the next request reloads it in a few seconds. `0` keeps it loaded. A prompt in pi, Claude Code or Codex starts the reload ahead of the first search |
| `MEMNEST_TTL_AUTOLOG_DAYS` | Legacy AutoLog retention window, defaults to 30; transcript events are permanent |
| `MEMNEST_ARCHIVE` | Set to `0` to stop writing archive JSONL before hard deletion |
| `MEMNEST_EXPOSE_SECRET_TOOLS` | Set to `1` to expose four vault tools to MCP and the pi extension; hidden by default |
| `MEMNEST_REBUILD_INDEXES` | Set to `1` for a full SQLite-to-Tantivy/HNSW rebuild at startup |

Reaching the HTTP API from something other than a local client takes more than a token. A cloud assistant such as ChatGPT, a Claude custom connector, or Grok calls the service from its own infrastructure, so the endpoint needs a public URL, and not every client can send a bearer header. See [connecting cloud assistants](web-connectors.md).

## Development checks

Run each package suite on its own. Each block is a subshell, so every line starts from the repository root:

```bash
(cd core                  && cargo check && cargo test --locked -- --test-threads=1)
(cd pi-extension          && npm install && npm run build && npm run smoke)
(cd adapters/generic-http && node test.mjs)
```

Against a running service, `scripts/verify-contract.sh` checks the claims in this documentation instead of the code behind them. It calls every endpoint the docs advertise, compares the tool list in the README against what `tools/list` returns, confirms the removed surfaces answer 404, and asserts that the files and CLI subcommands described here exist. Point it at a scratch instance rather than your own store:

```bash
scripts/verify-contract.sh http://127.0.0.1:3150 ./target/release/memnest /tmp/memnest-scratch
```

Core tests run serially because environment-variable and vault lifecycle tests share process-global state and interfere with one another under the default parallel Rust test runner. CI uses the same flag.

A smoke test writes into whichever store answers the URL it is given. Never point one at the store you actually use; see [CONTRIBUTING.md](../CONTRIBUTING.md).

## Read-only first-use diagnosis

Target the endpoint explicitly:

```bash
core/target/debug/memnest --host 127.0.0.1 --port 3111 status --diagnose
# If authentication is configured, supply the existing MEMNEST_TOKEN privately
# in the environment; do not paste it into logs, URLs, or shell history.
```

This performs only `GET /health` and MCP `tools/list` (POST `/mcp`), with a five-second
combined HTTP budget, 256 KiB per-response limit, no redirects or proxies, and no
DB/index/model initialization. Exit 0 means healthy contract + advertised scoped
search/paged-get fields, **not** successful embedding or complete client compatibility.
Exit 1 distinguishes transport/unreachable, HTTP 401/403 authentication failure,
invalid/old capability contracts, oversized replies and timeout. It never sends
memory text, invokes a memory tool, changes client settings, or prints the token.
Use only an endpoint you trust: explicit non-loopback HTTP sends the bearer token
without TLS. The flag uses `--host`/`--port`, not `MEMNEST_URL`.

The v0.3.0 health contract reports whether the embedding model is currently loaded,
the number of pending index operations, and whether a rebuild is required. An unloaded
model is normally lazy, not failed: the first write or search initializes it. Older
health contracts are shown as unknown. Remote capture remains unknown because service
health does not expose the watcher's state. `memnest --data-dir <watcher-state-dir>
status` reads that local heartbeat and last stored time, which may differ from the
server data directory. A fresh heartbeat is not proof that every transcript was
indexed. Diagnostic mode does not read the watcher state file. Existing `--doctor` is
**not** this read-only path: it writes a test file and opens indexes; do not use it as
a non-mutating live probe.

Recovery: unreachable → check the intended endpoint and service logs; authentication
failure → compare the server/client token configuration without printing it;
capability mismatch → use matching source core/client builds or released features.
Do not delete the DB or reinstall client settings to fix a token/schema mismatch.
For data recovery, use the offline backup/restore procedure above, retaining the
previous binary and complete data directory; a client-config backup is not a memory backup.

### Disposable first-memory / retrieval check

For a **temporary demo**, not an install or import of your real conversations:

```bash
cd core && cargo build --offline && cd ..
python3 scripts/test-status-diagnostic.py
python3 scripts/evaluate-coding-memory.py --output /tmp/memnest-evaluation.json
```

The evaluation requires the already populated `core/target/test-model-cache`; it
refuses a missing cache and blocks model downloads. The current fixture has 16 records
and 48 authored questions, including 26 questions whose requested fact is absent. It
creates a new temporary DB,
a random loopback endpoint and a disposable token, checks service identity before
writes, stores the explicit fixture, searches it, and removes only its own data and
child process. JSON results and the neighboring `.daemon.log` remain at the output
path. No real installation is probed. Actual retained user data belongs in the
configured service data directory, never this temporary demo. Setup's separate
scratch roundtrip *does* write to its configured service before trashing the probe.
Evaluation does not install capture.

See the fixed fixture and measured limitations in [the product plan](notes/product-upgrade-plan.ko.md) (Korean).

Diagnostic exit status is machine-readable: **0** for the two advertised contracts,
**1** for a diagnostic failure. Failure categories currently use human-readable fixed
messages, not distinct numeric codes or JSON. HTTP response strings (including
`version`, errors and tool descriptions) are not echoed: they may contain credentials,
server-local paths or terminal escapes. The explicitly requested endpoint is printed;
the local `--data-dir` and remote health `data_dir` are not. Use ordinary `status` for
the CLI version/local capture report. The stored evaluation JSON retains its original
pre-hardening diagnostic transcript rather than rewriting measured evidence.

Search scores are composite ranking scores, **not relevance probabilities**. The
fixture's negative-empty rate measures direct search, not automatic-context injection
abstention.
