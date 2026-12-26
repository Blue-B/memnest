# 설치

<!-- markdownlint-disable MD013 -->

[English](install.md) | [한국어](install.ko.md)

## 필요한 것

| 시스템 | 필요한 것 |
| --- | --- |
| Linux x86_64 | glibc 2.35 이상, systemd, Python 3 |
| Linux Arm64 | glibc 2.39 이상, systemd, Python 3 |
| macOS | Apple Silicon, Python 3 |
| Windows 10, 11(64비트 x86) | Visual C++ 재배포 가능 패키지(x64). Python 3은 에이전트를 연결할 때만 씀 |

디스크는 1.5GB쯤 비워 두세요. 임베딩 모델만 1.1GB입니다. 설치할 때 huggingface.co에서 내려받고, 중간에 끊기면 설치 명령을 다시 실행해 이어받습니다.

## Linux와 macOS

```bash
curl -fsSL https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.sh | bash
```

## Windows

PowerShell에서 실행합니다. 관리자 권한은 필요 없습니다.

```powershell
irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1 | iex
```

## 설치하면 바뀌는 것

- 프로그램을 설치하고 서버와 수집기를 시작합니다. 로그인할 때마다 둘 다 자동으로 시작됩니다.
- Claude Code, Codex, Cursor 설정을 찾아 memnest MCP 서버를 추가합니다. 이미 있는 memnest 항목은 그대로 둡니다.
- Claude Code와 Codex에 [작업 카드](task-cards.ko.md)용 훅을 추가합니다. Codex에서는 `/hooks`를 열어 한 번 승인해야 합니다.
- 설정 파일은 바꾸기 전에 모두 복사해 두고, 되돌리는 명령을 화면에 보여 줍니다.

| 시스템 | 프로그램 | 로그 |
| --- | --- | --- |
| Linux | `~/.local/bin/memnest` | `journalctl --user -u memnest -u memnest-watch` |
| macOS | `~/.local/bin/memnest` | `~/Library/Logs/Memnest` |
| Windows | `%LOCALAPPDATA%\memnest\bin` | `%LOCALAPPDATA%\memnest\logs` |

데이터는 어느 시스템에서나 `~/.memnest`에 저장됩니다.

## pi

```bash
pi install npm:pi-memnest@0.8.2
```

pi에서 `/memnest`를 입력하면 연결 상태가 나옵니다.

## 잘 되는지 확인하기

```bash
memnest status
```

서비스에 연결되고 대화 수집이 켜져 있다고 나오면 됩니다. 그다음 에이전트에게 무언가를 기억하라고 하고, 새 세션에서 물어보세요.

## 업그레이드

설치 명령을 다시 실행하면 됩니다. 데이터와 서비스 설정은 그대로 남습니다. pi는 확장의 새 버전을 설치하세요.

0.7.0 이하에서 올릴 때 데이터를 변환할 필요는 없습니다. 예전 버전이 같은 대화를 두 번 저장했다면 [사본을 정리](operations.ko.md#두-번-저장된-대화)할 수 있습니다.

## 제거

프로그램을 지우고 Claude Code, Codex, Cursor 설정에서 memnest 항목만 뺍니다. 그 밖의 설정은 그대로 둡니다.

```bash
~/.local/share/memnest/scripts/uninstall-linux.sh --user   # Linux
~/.local/share/memnest/scripts/uninstall-macos.sh          # macOS
```

```powershell
powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\memnest\scripts\uninstall-windows.ps1"
```

데이터는 남습니다. 자동 백업까지 모두 지우려면 `--remove-data`를 붙이세요. Windows에서는 `-RemoveData`입니다.

## WSL

WSL 안에서 Linux 설치 명령을 실행하세요. WSL 안에서 쓰는 에이전트는 이것으로 충분합니다.

Windows에서 실행하는 에이전트는 세션 파일을 Windows 쪽에 남깁니다. 그 파일도 수집하려면 수집기를 하나 더 실행하세요.

```bash
memnest --data-dir ~/.memnest-windows watch --path /mnt/c/Users/<사용자>/.claude/projects
```

따로 지정한 데이터 폴더에는 이 두 번째 수집기가 어디까지 읽었는지만 저장됩니다. 메시지는 같은 서버로 갑니다.

Windows용 memnest와 WSL용 memnest를 같은 포트로 함께 쓰지 마세요. WSL은 Windows와 `localhost`를 공유해서, 먼저 시작한 쪽이 양쪽 요청에 모두 답합니다.

## 그 밖의 설치 방법

**소스로 설치.** Git과 Rust 1.89 이상이 필요합니다. Intel Mac은 이 방법만 됩니다.

```bash
git clone https://github.com/Blue-B/memnest && cd memnest/core
cargo build --release
scripts/setup.sh --user --bin target/release/memnest
```

**특정 버전 설치.** `bash` 앞에 `VERSION=v0.8.2`을 붙이세요. Windows에서는 `$env:MEMNEST_VERSION`을 설정합니다.

**포트 바꾸기.** Linux와 macOS는 `MEMNEST_PORT=3222 scripts/setup.sh …`, Windows는 다음과 같습니다.

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1))) -Port 3222
```

**Linux 시스템 서비스.** `--system`을 붙이면 서버가 root로 돌고 데이터는 `/var/lib/memnest`에 저장됩니다. 이때 대화를 수집하려면 데스크톱 사용자가 `memnest watch`를 따로 실행해야 합니다.

**직접 고친 systemd 유닛.** 추가한 `Environment=` 줄은 그대로 둡니다. `ExecStart`를 바꿨거나 추가 설정 파일이나 심볼릭 링크가 있으면 아무것도 바꾸지 않고 멈춥니다. 이때는 프로그램 파일만 직접 바꾸고 서비스를 다시 시작하세요.

**다른 MCP 클라이언트.** `http://127.0.0.1:3111/mcp`에 연결하세요. 예시는 [어댑터 문서](../adapters/README.ko.md)에 있습니다.
