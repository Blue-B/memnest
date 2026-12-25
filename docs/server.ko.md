# 서버

<!-- markdownlint-disable MD013 MD033 -->

[English](server.md) | [한국어](server.ko.md)

서버는 Rust로 만든 프로세스 하나이고, 웹 프레임워크는 [axum](https://github.com/tokio-rs/axum)과 Tokio를 씁니다. `127.0.0.1:3111`에서 요청을 받으므로, 설정을 바꾸지 않는 한 같은 컴퓨터의 프로그램만 접속할 수 있습니다.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/server.ko-dark.svg">
    <img src="assets/server.ko-light.svg" alt="HTTP와 MCP 요청은 접근 확인을 거치고 stdio MCP는 거치지 않는다. 모두 같은 처리 코드를 쓰며, SQLite와 벡터, 키워드 색인, 임베딩 모델을 함께 쓴다." width="960">
  </picture>
</p>

## 접속 방법

| 방법 | 쓰는 곳 |
| --- | --- |
| HTTP API, JSON | pi 확장, `memnest watch`, `memnest hook`, 직접 만든 스크립트 |
| HTTP 기반 MCP, `POST /mcp` | Claude Code, Codex, Cursor와 그 밖의 MCP 클라이언트 |
| stdio 기반 MCP, `memnest --mcp` | 프로세스를 직접 띄우는 방식만 지원하는 클라이언트 |

세 방법 모두 같은 코드를 실행하므로, 한쪽에서 저장한 기억이 다른 쪽에서도 보입니다. MCP 주소는 일반 JSON으로 답하고 이벤트 스트림은 열지 않습니다.

## 접근 확인

HTTP 요청에는 세 방식 중 하나가 적용됩니다.

| 방식 | 켜는 방법 | 접속할 수 있는 쪽 |
| --- | --- | --- |
| 로컬 | 기본값 | 이 컴퓨터의 모든 프로그램. 다른 웹사이트에서 온 요청은 거부 |
| 토큰 | `MEMNEST_TOKEN` | `Authorization: Bearer <토큰>`을 보낸 요청 |
| 정책 | `MEMNEST_ACCESS_POLICY` | 등록된 사용자. 저마다 토큰과 프로젝트 권한이 있음. [팀 권한](team-access.ko.md) 참고 |

금고는 더 엄격합니다. 로컬 방식에서도 `~/.memnest/api-token` 파일의 토큰을 요구합니다. 이 파일은 내 사용자 계정만 읽을 수 있습니다.

토큰이나 정책 없이 `127.0.0.1`이 아닌 주소로 열려고 하면 서버가 시작하지 않습니다. TLS는 직접 제공하지 않습니다.

stdio 방식의 MCP는 확인을 거치지 않습니다. 프로세스를 띄운 클라이언트가 이미 내 계정으로 실행되고 있기 때문입니다.

## 주소 목록

| 묶음 | 주소 |
| --- | --- |
| 기억 | `POST /search`, `/add`, `/update`, `/delete`, `/restore`, `/purge`, `/recent`, `/reviewed`, `GET /chunk/{id}` |
| 작업 카드 | `POST /task-card`, `/task-card/hook` |
| 금고 | `GET`, `POST /secrets`, `GET`, `DELETE /secrets/{key}` |
| 관리 | `POST /prune`, `/retention`, `/warm` |
| 상태 | `GET /health`, `/stats`, `/audit` |
| MCP | `POST /mcp` |

```bash
curl -s http://127.0.0.1:3111/search -H 'content-type: application/json' \
  -d '{"query": "스테이징 포트", "cwd": "/work/shop"}'
```

## 뒤에서 도는 작업

| 작업 | 시점 |
| --- | --- |
| 기한이 지난 기록 정리, 휴지통 비우기 | 시작하고 2분 뒤, 그다음 하루에 한 번 |
| 매일 백업 | 시작할 때, 그다음 한 시간마다 확인 |
| 임베딩 모델 내리기 | 15분 동안 쓰지 않았을 때 |
| 벡터 파일 쓰기 | 바뀐 기록이 128개 쌓였을 때와 서버가 멈출 때 |

## 갑자기 꺼졌을 때

기억과 색인 작업을 SQLite 트랜잭션 하나로 씁니다. 색인을 고치기 전에 프로세스가 죽어도 작업이 남아 있어서 다음에 시작할 때 이어서 끝냅니다.

데이터 폴더 하나에는 프로세스 하나만 쓸 수 있습니다. 서버를 하나 더 띄우거나 서비스가 도는 중에 `--mcp`를 띄우면, 데이터를 망가뜨리지 않고 오류를 내며 멈춥니다.

## 설치되는 서비스

| 시스템 | 서버 | 수집기 |
| --- | --- | --- |
| Linux(systemd 사용자 서비스) | `memnest.service` | `memnest-watch.service` |
| macOS(launchd) | `io.memnest.service` | `io.memnest.watch` |
| Windows(작업 스케줄러) | `Memnest` | `Memnest Watch` |
