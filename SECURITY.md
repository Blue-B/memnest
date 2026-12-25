# Security

[English](SECURITY.md) | [한국어](SECURITY.ko.md)

## Reporting a vulnerability

Please do not open a public issue. Use "Report a vulnerability" on the
[Security tab](https://github.com/Blue-B/memnest/security/advisories), or write
to `source_vs@naver.com` with "memnest security" in the subject.

Include the version (`memnest --version`), how you reached memnest (HTTP, MCP or
a command) and the shortest way to reproduce the problem. Leave real keys and
data out of the first message.

memnest has one maintainer. You can expect a first answer within about a week,
and a reminder is welcome if it takes longer.

## Supported versions

| Version | Fixes |
| --- | --- |
| 0.8.x | yes |
| older | no, please upgrade |

## What memnest protects

- **Other machines** cannot connect. The server listens on `127.0.0.1` and does
  not start on another address without a token or an access policy.
- **Websites** in your browser cannot use the server. Requests from another
  origin are refused.
- **The files** in `~/.memnest` are readable by their owner only, on Linux and
  macOS.
- **Vault values** are encrypted with AES-256-GCM. Reading them over HTTP always
  needs a token. If the key is wrong, the server does not start.
- **Task cards** can only be written through the task card tool, so a stored
  text cannot pretend to be your instructions.

How the vault and redaction work is described in [storage](docs/storage.md), the
access modes in [server](docs/server.md#access-check).

## What it does not protect

- **Memories are open to every program on the computer.** They are not
  encrypted, and the local API answers without a password. If other people have
  accounts on the same machine, set `MEMNEST_TOKEN`. Use disk encryption if the
  computer could be stolen.
- **Redaction misses things.** It recognizes common shapes of keys and
  passwords. Keep real credentials in the vault.
- **Agents pass on what they read.** A search result goes to the provider of the
  model that asked for it.
- **Stored text can be hostile.** A record may contain instructions written by
  someone else. Agents are told to treat records as reference, which lowers the
  risk of prompt injection without removing it.
- **Deleting leaves other copies.** Session files written by the agents and
  older backups are not changed.
- **Backups contain the vault key.** Whoever has a backup can read the vault.
- **There is no TLS.** For access from another machine, put a reverse proxy with
  TLS and rate limits in front of the server.

The points above are known, so please report something only if it goes beyond
them: getting past the access check, reading vault values without the key, or
stored text that leads to code being executed.

Vulnerabilities in a dependency are best reported to that project first. The
dependencies are listed in
[`core/THIRD_PARTY_NOTICES.md`](core/THIRD_PARTY_NOTICES.md). Reports about
behaviour in the project follow the [Code of Conduct](CODE_OF_CONDUCT.md).
