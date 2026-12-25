# Installation

<!-- markdownlint-disable MD013 -->

[English](install.md) | [한국어](install.ko.md)

## Requirements

| System | Needs |
| --- | --- |
| Linux x86_64 | glibc 2.35 or newer, systemd, Python 3 |
| Linux Arm64 | glibc 2.39 or newer, systemd, Python 3 |
| macOS | Apple Silicon, Python 3 |
| Windows 10 or 11, 64-bit x86 | Visual C++ Redistributable (x64). Python 3 is only used to connect agents. |

Plan for about 1.5 GB of disk space. The embedding model alone is 1.1 GB. The installer downloads it from huggingface.co, and running the installer again continues an interrupted download.

## Linux and macOS

```bash
curl -fsSL https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.sh | bash
```

## Windows

In PowerShell, without administrator rights:

```powershell
irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1 | iex
```

## What the installer changes

- It installs the program, starts the server and the watcher, and starts both again when you log in.
- It adds the memnest MCP server to the Claude Code, Codex and Cursor settings it finds. Existing memnest entries stay as they are.
- It adds a hook for [task cards](task-cards.md) to Claude Code and Codex. Codex asks you to approve it once through `/hooks`.
- It copies every settings file before changing it and prints the command that puts the copies back.

| System | Program | Logs |
| --- | --- | --- |
| Linux | `~/.local/bin/memnest` | `journalctl --user -u memnest -u memnest-watch` |
| macOS | `~/.local/bin/memnest` | `~/Library/Logs/Memnest` |
| Windows | `%LOCALAPPDATA%\memnest\bin` | `%LOCALAPPDATA%\memnest\logs` |

Data is stored in `~/.memnest` on every system.

## pi

```bash
pi install npm:pi-memnest@0.8.0
```

Type `/memnest` in pi to check the connection.

## Check that it works

```bash
memnest status
```

You should see that the service is reachable and that capture is active. Then ask your agent to remember something, and ask for it in a new session.

## Upgrading

Run the install command again. Your data and your service settings are kept. For pi, install the new version of the extension.

Upgrading from 0.7.0 or earlier needs no migration. If older versions stored some conversations twice, [remove the copies](operations.md#conversations-stored-twice).

## Uninstalling

This removes the program and takes memnest out of the settings of Claude Code, Codex and Cursor. Everything else in those settings stays as it is.

```bash
~/.local/share/memnest/scripts/uninstall-linux.sh --user   # Linux
~/.local/share/memnest/scripts/uninstall-macos.sh          # macOS
```

```powershell
powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\memnest\scripts\uninstall-windows.ps1"
```

Your data stays. To delete it together with the daily backup, add `--remove-data`, or `-RemoveData` on Windows.

## WSL

Install memnest inside WSL with the Linux command. The agents that run inside WSL are then covered.

A Windows agent writes its session files on the Windows side, so point a second watcher at them:

```bash
memnest --data-dir ~/.memnest-windows watch --path /mnt/c/Users/<name>/.claude/projects
```

The extra data folder only holds the reading positions of this second watcher. The messages go to the same server.

Do not run a Windows memnest and a WSL memnest on the same port. WSL shares `localhost` with Windows, and whichever starts first answers for both.

## Other setups

**From source.** You need Git and Rust 1.89 or newer. This is also the only way on an Intel Mac.

```bash
git clone https://github.com/Blue-B/memnest && cd memnest/core
cargo build --release
scripts/setup.sh --user --bin target/release/memnest
```

**A specific version.** Set `VERSION=v0.8.1` before `bash`, or `$env:MEMNEST_VERSION` on Windows.

**Another port.** `MEMNEST_PORT=3222 scripts/setup.sh …` on Linux and macOS. On Windows:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1))) -Port 3222
```

**A system service on Linux.** `--system` runs the server as root with its data in `/var/lib/memnest`. Conversations are then not captured unless a desktop user runs `memnest watch`.

**A customized systemd unit.** The installer keeps `Environment=` lines you added. If it finds a changed `ExecStart`, a drop-in or a symlink, it stops without changing anything. Replace the program file yourself in that case and restart the service.

**Other MCP clients.** Point them at `http://127.0.0.1:3111/mcp`. Examples are in [adapters](../adapters/README.md).
