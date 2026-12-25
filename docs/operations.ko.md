# 운영

<!-- markdownlint-disable MD013 -->

[English](operations.md) | [한국어](operations.ko.md)

백업, 정리, 문제가 생겼을 때 할 일을 다룹니다. 설치는 [설치 문서](install.ko.md)에, 바꿀 수 있는 값은 [설정 문서](configuration.ko.md)에 있습니다.

## 매일 자동 백업

서버는 하루에 한 번 스스로 백업해 `~/.memnest.backups`에 압축해 두고, 최신 하나만 남깁니다. 꺼져 있던 컴퓨터는 서버가 시작되면 곧 백업합니다. 날짜는 UTC 자정, 한국 시간으로 오전 9시에 바뀝니다.

새 백업을 다 쓰고 검사한 뒤에만 이전 백업을 지웁니다. 새 데이터베이스가 이전 것의 절반보다 작으면 둘 다 남깁니다. 데이터가 사라져 빈 상태로 다시 시작했을 때 마지막 정상 백업을 덮어쓰지 않기 위해서입니다.

백업은 같은 디스크에 있고 금고 키도 들어 있습니다. 디스크 고장까지 대비하려면 다른 곳에 직접 백업하세요.

## 직접 백업하기

```bash
memnest --backup-dir /media/usb/memnest-2026-12-25
```

서버가 도는 중에도 됩니다. 대상 폴더는 아직 없어야 합니다. 검색 색인과 모델은 다시 만들 수 있어서 넣지 않습니다.

## 복원하기

서비스를 멈추고, 복원하고, 다시 시작합니다. Linux에서는 이렇게 합니다.

```bash
systemctl --user stop memnest-watch memnest
memnest --restore-dir ~/.memnest.backups/daily-2026-12-25 --force
systemctl --user start memnest memnest-watch
```

`--force`는 지금 데이터를 백업으로 바꿉니다. 백업을 먼저 검사하고, 백업이 깨져 있으면 지금 데이터를 건드리지 않습니다. 검색 색인은 다음에 시작할 때 다시 만듭니다.

자동 백업은 0.8.0 이상에서만 복원할 수 있습니다.

다른 컴퓨터로 옮길 때는 기존 컴퓨터에서 백업하고, 폴더를 복사해서 새 컴퓨터에서 복원하세요.

## 기록을 보관하는 기간

| 기록 | 보관 기간 |
| --- | --- |
| 수집한 대화 | 지울 때까지 |
| 저장한 기억과 작업 카드 | 지울 때까지 |
| 휴지통 | 30일 |
| 새 기록으로 대체된 옛 기록 | 지울 때까지 |

휴지통에 있는 기록은 ID로 되돌립니다.

```bash
curl -s http://127.0.0.1:3111/restore -H 'content-type: application/json' \
  -d '{"ids": ["manual_..."]}'
```

휴지통의 기록을 바로 없애려면 같은 내용을 `/purge`로 보내세요. 두 명령 모두 에이전트의 세션 파일과 예전 백업은 건드리지 않습니다.

## 두 번 저장된 대화

0.7.0 이하 버전은 같은 대화를 두 번 저장할 수 있었습니다. 다음 명령은 사본의 개수만 세고 아무것도 바꾸지 않습니다.

```bash
memnest dedupe
```

사본을 휴지통으로 옮기려면 이렇게 합니다.

```bash
systemctl --user stop memnest-watch memnest
memnest dedupe --apply
systemctl --user start memnest memnest-watch
```

같은 원래 메시지에서 나온 것이 확인된 사본만 고르고, 하나는 반드시 남깁니다. 되돌리고 싶으면 명령이 알려 주는 파일을 30일 안에 `/restore`로 보내세요.

## 문제가 생겼을 때

먼저 `memnest status`를 실행하세요. 서버 상태, 마지막으로 대화를 저장한 시각, 마지막 백업이 나옵니다.

| 증상 | 확인할 것 |
| --- | --- |
| 서비스에 연결되지 않음 | [로그](install.ko.md#설치하면-바뀌는-것)를 보세요. 다른 프로그램이 3111 포트를 쓰고 있을 수 있습니다. |
| 대화가 저장되지 않음 | 에이전트가 같은 컴퓨터에서 같은 사용자로 실행돼야 합니다. 설치하기 전의 대화는 [따로 가져와야](history-import.ko.md) 합니다. |
| 분명히 한 말이 검색되지 않음 | 다른 폴더에서 한 말일 수 있습니다. 에이전트에게 모든 프로젝트에서 찾으라고 하거나 `memnest search --all <단어>`를 실행하세요. |
| `401` | 서버가 요구하는 토큰을 클라이언트가 보내지 않았습니다. 양쪽에 같은 `MEMNEST_TOKEN`을 설정하세요. |
| `vault key validation failed` | `master.key`가 저장된 금고와 맞지 않습니다. 원래 파일을 되돌려 놓거나 백업을 복원하세요. |
| 다른 프로세스가 저장소를 쓰고 있음 | 같은 폴더를 쓰는 memnest가 하나 더 있습니다. 클라이언트를 `--mcp`로 설정했을 때 흔히 생깁니다. 그 클라이언트를 `http://127.0.0.1:3111/mcp`에 연결하세요. |
| 첫 검색이 느림 | 모델을 올리는 중입니다. 설치하고 처음이라면 내려받는 중입니다. |

`memnest status --diagnose`는 MCP 연결까지 확인하며 아무것도 바꾸지 않습니다.

## 이전 버전으로 돌아가기

이전 버전은 자동 백업을 읽지 못하므로 먼저 `--backup-dir`로 백업하세요. 0.6.1보다 앞선 버전으로 돌아간다면 프로그램을 바꾸기 전에 수집기가 읽은 위치도 내보내야 합니다.

```bash
systemctl --user stop memnest-watch
memnest watch-export > ~/watch-state.json && mv ~/watch-state.json ~/.memnest/watch-state.json
```
