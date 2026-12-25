# 설정

<!-- markdownlint-disable MD013 -->

[English](configuration.md) | [한국어](configuration.ko.md)

memnest는 설정하지 않아도 동작합니다. 바꾸고 싶은 것이 있으면 환경 변수로 정합니다. 프로세스가 시작할 때 읽습니다.

Linux에서는 서비스에 추가하고 다시 시작하세요.

```bash
systemctl --user edit --full memnest     # 예: Environment=MEMNEST_TTL_AUTOLOG_DAYS=60 줄을 추가
systemctl --user restart memnest
```

## 서버

| 변수 | 기본값 | 하는 일 |
| --- | --- | --- |
| `MEMNEST_DATA_DIR` | `~/.memnest` | 데이터 위치. `--data-dir`과 같음 |
| `MEMNEST_TOKEN` | 없음 | 모든 요청에 이 토큰을 요구 |
| `MEMNEST_ACCESS_POLICY` | 없음 | [팀 권한](team-access.ko.md) 정책 파일 |
| `MEMNEST_ALLOWED_HOSTS` | 없음 | 브라우저가 서버에 접속할 때 쓸 수 있는 호스트 이름을 쉼표로 추가 |
| `MEMNEST_EXPOSE_SECRET_TOOLS` | 꺼짐 | `1`이면 에이전트에게 금고 도구를 보여 줌 |
| `MEMNEST_MASTER_KEY` | 없음 | `master.key` 파일 대신 쓸 금고 키 |

주소는 `--host`와 `--port`로 정합니다.

## 검색과 임베딩

| 변수 | 기본값 | 하는 일 |
| --- | --- | --- |
| `MEMNEST_EMBED_IDLE_UNLOAD_SECS` | `900` | 이 시간(초) 동안 쓰지 않으면 모델을 내림. `0`이면 계속 올려 둠 |
| `MEMNEST_EMBED_MODEL` | `intfloat/multilingual-e5-base` | 지원하는 다른 모델. 예: `BAAI/bge-m3` |
| `MEMNEST_EMBED_DIM` | `768` | 그 모델의 벡터 크기. `BAAI/bge-m3`는 `1024` |
| `MEMNEST_EVIDENCE_URL`, `MEMNEST_EVIDENCE_MODEL` | 없음, `qwen2.5:3b` | `evidence_only` 검색에 쓸 로컬 Ollama 주소와 모델 |
| `MEMNEST_REBUILD_INDEXES` | 꺼짐 | `1`이면 다음에 시작할 때 검색 색인을 다시 만듦 |

모델은 기록을 저장하기 전에 정하세요. 이미 저장한 기록에는 예전 모델의 벡터가 그대로 남습니다.

## 보관 기간

| 변수 | 기본값 | 하는 일 |
| --- | --- | --- |
| `MEMNEST_TRASH_RETENTION_DAYS` | `30` | 휴지통을 비울 때까지의 일수. 0~3,650 |
| `MEMNEST_TTL_AUTOLOG_DAYS` | `30` | 아주 옛날 버전이 남긴 로그의 보관 기간. 수집한 대화는 만료되지 않음 |
| `MEMNEST_ARCHIVE` | 꺼짐 | `1`이면 기록을 완전히 지우기 전에 `archive/`에 평문 사본을 남김 |

## 클라이언트

수집기, 훅, `memnest search --saved`, pi 확장이 읽습니다.

| 변수 | 기본값 | 하는 일 |
| --- | --- | --- |
| `MEMNEST_URL` | `http://127.0.0.1:3111` | 서버 주소 |
| `MEMNEST_TOKEN` | 없음 | 보낼 토큰. 같은 컴퓨터이거나 HTTPS일 때만 보냄 |
| `MEMNEST_ALLOWED_MODEL_PROVIDERS` | 전부 | pi 전용. 기억을 읽어도 되는 제공자 |

## 명령

| 명령 | 하는 일 |
| --- | --- |
| `memnest` | 서버 실행 |
| `memnest status` | 서버, 대화 수집, 백업이 잘 되는지 보기 |
| `memnest search <단어>` | 서버 없이 세션 파일 검색 |
| `memnest watch` | 대화 수집 |
| `memnest dedupe` | 두 번 저장된 대화 세기 |
| `memnest hook` | 에이전트의 프롬프트 훅에 응답 |
| `memnest --mcp` | stdio 방식 MCP 서버로 실행 |
| `memnest --warmup-embedding` | 모델을 지금 내려받기 |
| `memnest --backup-dir <폴더>`, `--restore-dir <폴더>` | [백업과 복원](operations.ko.md) |

명령마다 쓸 수 있는 옵션은 `memnest <명령> --help`로 볼 수 있습니다.
