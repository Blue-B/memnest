# 저장소

<!-- markdownlint-disable MD013 MD033 -->

[English](storage.md) | [한국어](storage.ko.md)

모든 데이터는 `~/.memnest`에 있습니다. 대화와 기억이 저장되는 길과 비밀번호가 저장되는 길이 따로 있고, 두 길은 같은 SQLite 파일 안에서만 만납니다.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/storage.ko-dark.svg">
    <img src="assets/storage.ko-light.svg" alt="대화와 기억은 가리기와 임베딩을 거쳐 chunks 표에 저장되고 거기서 검색 색인이 만들어진다. 금고 값은 AES-256-GCM으로 암호화해 secrets 표에 저장하며 색인에 넣지 않는다." width="960">
  </picture>
</p>

## 파일

| 경로 | 내용 | 암호화 | 없어지면 |
| --- | --- | --- | --- |
| `memory.db` | 대화, 기억, 작업 카드, 금고 | 금고 값만 | 백업에서 복원 |
| `master.key` | 금고 키 | 안 함 | 금고 값을 다시 읽을 수 없음 |
| `api-token` | 금고 API 토큰 | 안 함 | 새로 만듦 |
| `text_index/` | 키워드 색인 | 안 함 | `memory.db`에서 다시 만듦 |
| `vectors/` | 검색용 벡터 | 안 함 | `memory.db`에서 다시 만듦 |
| `models/` | 임베딩 모델, 1.1GB | 안 함 | 다시 내려받음 |
| `watch-cursors.db`, `watch-state.json` | 세션 파일마다 읽은 위치 | 안 함 | 둘 다 없으면 각 파일의 끝에서부터 읽음 |
| `audit.log` | 정리 작업 기록. 내용은 없음 | 안 함 | 다른 데에 영향 없음 |

Linux와 macOS에서는 내 사용자 계정만 이 폴더를 읽을 수 있습니다. 매일 백업은 옆에 있는 `~/.memnest.backups`에 저장되고 `master.key`도 들어 있습니다.

## 대화와 기억

### 기록 하나의 모양

대화 한 마디, 저장한 기억, 작업 카드는 모두 `chunks` 표의 한 줄입니다.

```json
{
  "id": "transcript_9f2c…",
  "project": "ws_shop_4be1…",
  "document": "User said: 스테이징 포트 8443으로 바뀌었어",
  "embedding": "16비트 숫자 768개",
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

`transcript_`로 시작하는 ID는 수집한 대화이고, `manual_`로 시작하는 ID는 사용자나 에이전트가 저장한 기억입니다. 8,000자가 넘는 메시지는 여러 기록으로 나눕니다.

### 모음

`project` 값에 따라 어디서 찾을 수 있는지가 정해집니다.

| 모음 | 내용 |
| --- | --- |
| `ws_<폴더>_<해시>` | 폴더 하나의 기록. 해시는 전체 경로로 만들어서 이름이 같은 `app` 폴더 두 개도 섞이지 않음 |
| `playbook` | 모든 폴더가 함께 쓰는 기록 |
| `task-cards`, `task-cards-done` | 진행 중인 [작업 카드](task-cards.ko.md)와 끝난 카드 |
| `_superseded` | 새 기록으로 대체된 옛 기록. 검색에는 안 나오고 ID로 읽을 수 있음 |
| `_trash` | 지운 기록. 30일 보관 |

### 비밀번호 가리기

저장하기 전에 비밀번호나 키처럼 보이는 부분을 `[REDACTED]` 같은 표시로 바꿉니다. 대상은 다음과 같습니다.

- OpenAI, Anthropic, GitHub, GitLab, npm, Slack, Stripe, AWS, Google, Hugging Face의 API 키와 토큰
- 개인 키, JSON 웹 토큰, `Bearer` 헤더
- `password: 값`, `token=값`, URL에 들어 있는 비밀번호
- `비밀번호`, `비번`, `암호` 뒤에 숫자나 기호가 섞인 값이 오는 경우

모든 비밀번호를 알아볼 수는 없으니 안전망으로만 생각하세요. 원문은 에이전트의 세션 파일에 그대로 남아 있습니다.

### 삭제

`memory_delete`는 기록을 휴지통으로 옮깁니다. 30일 동안 되돌릴 수 있습니다. 그 뒤이거나 `POST /purge`를 부르면 데이터베이스와 색인에서 지웁니다. 대화는 ID만 남겨서 같은 메시지를 다시 수집하지 않게 합니다.

저장소 밖의 사본은 지우지 않습니다. 에이전트의 세션 파일과 예전 백업이 여기에 해당합니다.

## 금고

금고에는 비밀번호나 API 키처럼 검색에 나오면 안 되는 값을 넣습니다.

1. 서버가 `master.key`를 읽습니다. 처음 시작할 때 만드는 32바이트 임의 값입니다. `MEMNEST_MASTER_KEY`로 직접 정할 수도 있습니다.
2. Argon2id(64MiB, 3회)로 256비트 키를 만들어 메모리에만 둡니다.
3. 값마다 새 임의 nonce를 써서 AES-256-GCM으로 암호화합니다. 항목 이름도 검증에 들어가므로, 암호문을 다른 항목으로 옮기면 풀리지 않습니다.
4. 결과를 `secrets` 표에 저장합니다. 임베딩하거나 색인하지 않고 검색 결과로도 내보내지 않습니다.

항목의 이름, 종류, 메모는 목록에 보여 줘야 해서 암호화하지 않습니다. 이름에 비밀번호를 적지 마세요.

`MEMNEST_EXPOSE_SECRET_TOOLS=1`을 설정하지 않으면 에이전트에게 금고 도구가 보이지 않습니다. HTTP로 쓸 때는 토큰도 필요합니다. [접근 확인](server.ko.md#접근-확인)을 참고하세요.

키가 저장된 값과 맞지 않으면 서버가 시작하지 않습니다. 암호화하지 않고 저장하는 일은 없습니다.

## 그 밖의 표

| 표 | 내용 |
| --- | --- |
| `index_queue`, `vector_delta`, `index_meta` | 아직 반영하지 않은 색인 변경 |
| `workspaces` | `ws_` 모음에 해당하는 폴더 이름 |
| `transcript_tombstones` | 영구히 지운 대화의 ID |
| `processing_jobs` | 최근 저장 작업의 상태. 90일 보관, 글은 없음 |
| `memory_aliases` | 다른 기록을 가리키게 된 옛 ID |
| `access_events` | 정책 방식의 감사 기록. 내용은 없음 |
