# 기억 도구

<!-- markdownlint-disable MD013 -->

[English](tools.md) | [한국어](tools.ko.md)

에이전트가 쓰는 도구입니다. 평소에는 에이전트에게 말만 하면 알아서 값을 채웁니다. 이 문서는 에이전트 지침이나 스크립트, 연동을 직접 만들 때 보세요.

| 도구 | 쓰임 |
| --- | --- |
| `memory_search` | 기록 찾기 |
| `memory_get` | 기록 하나를 앞뒤 대화와 함께 전부 읽기 |
| `memory_remember` | 저장하기 |
| `memory_update` | 저장한 기록 고치기 |
| `memory_delete` | 휴지통으로 옮기기 |
| `task_card` | [작업 카드](task-cards.ko.md) 저장하고 열기 |
| `secret_set`, `secret_get`, `secret_list`, `secret_delete` | [금고](storage.ko.md#금고). `MEMNEST_EXPOSE_SECRET_TOOLS=1`을 설정해야 보임 |

## 찾기

```text
memory_search query="스테이징 포트" cwd="/work/shop"
```

| 값 | 뜻 |
| --- | --- |
| `query` | 질문이나 단어 |
| `cwd` | 이 폴더의 기록과 `playbook`에서 찾기 |
| `project` | 모음 하나에서 찾기. `all`이면 전체 |
| `n_results` | 1~50개, 기본 3개 |
| `recent_first` | 최신순으로 보기 |
| `category` | 이 분류로 저장한 기록만 |
| `evidence_only` | 로컬 Ollama 모델이 답의 근거가 되는 문장을 고름. `MEMNEST_EVIDENCE_URL`이 필요 |

MCP 클라이언트는 `cwd`나 `project` 중 하나를 꼭 넣어야 합니다. pi 확장은 지금 폴더를 자동으로 넣습니다.

```text
[1] 2026-12-11 project=shop-api score=0.2531 id=manual_5ea65b71...
    doc_len=96 returned_chars=96
    배포는 release 브랜치에서만 하고 금요일에는 하지 않는다.
```

긴 기록은 질문과 맞는 부분을 중심으로 600자쯤만 보여 줍니다. `doc_len`이 전체 길이입니다.

## 읽기

```text
memory_get id="transcript_9f2c..." before=2 after=2
```

`before`와 `after`를 넣으면 같은 세션의 앞뒤 대화를 다섯 개까지 함께 읽습니다. `max_chars`는 한 번에 받을 글자 수로, 1~30,000자이고 기본은 8,000자입니다. 응답에 `has_more`가 있으면 `offset`에 `next_offset` 값을 넣어 다시 부르세요.

## 저장하기

```text
memory_remember text="스테이징은 8443 포트에서 돈다" cwd="/work/shop" memory_kind="fact"
```

| 값 | 뜻 |
| --- | --- |
| `text` | 저장할 글. 쓴 그대로 저장 |
| `cwd` 또는 `project` | 저장할 곳. 어디서나 통하는 내용이면 `project="playbook"` |
| `memory_kind` | `record`, `fact`, `rule`, `procedure` |
| `importance` | `knowledge`(기본값), `decision`, `preference`, `log` |
| `supersedes` | 이 기록이 대체할 옛 기록의 ID |

같은 주제의 기록이 이미 있으면 응답에 함께 나옵니다. 비슷한 기록을 하나 더 만드는 대신 옛 기록을 대체할 수 있습니다. 대체된 기록은 검색에서 빠지고 ID로는 계속 읽을 수 있습니다.

`memory_update`는 기록을 그 자리에서 고칩니다. 오타를 고칠 때 쓰고, 사실 자체가 바뀌었으면 `supersedes`를 쓰세요.

### 시도해 본 방법 남기기

`approach`에 시도한 결과를 적을 수 있습니다.

```json
{
  "text": "시스템 컴파일러로 빌드하면 실패한다",
  "project": "shop-api",
  "approach": {
    "status": "failed",
    "applicability": "Linux x86_64, 컴파일러 17, 오프라인 빌드",
    "evidence": "종료 코드 1, 헤더 파일 없음"
  }
}
```

`status`는 `proposed`(제안), `failed`(실패), `reported_success`(성공했다고 보고) 중 하나입니다. memnest는 에이전트가 보고한 내용을 저장할 뿐 맞는지 확인하지 않습니다.

### 파일과 함께 남기기

해결 방법을 저장할 때 관련 파일을 함께 적어 두면, 나중에 그 파일이 바뀌었는지 확인할 수 있습니다.

```bash
memnest evidence --cwd "$PWD" remember --text "빌드 해결: 링커 버전 고정" \
  --file Cargo.toml --file build.rs \
  --status reported_success --applicability "Linux x86_64"

memnest evidence --cwd "$PWD" check manual_5ea65b71...
```

`check`는 `unchanged`(그대로), `changed`(바뀜), `unavailable`(읽을 수 없음), `different_workspace`(다른 폴더), `not_recorded`(적어 둔 파일 없음) 중 하나로 답합니다. 파일 16개까지 SHA-256 해시로 비교하고 파일 내용은 저장하지 않습니다. 파일이 그대로라고 해서 해결 방법이 맞다는 뜻은 아닙니다.

## HTTP로 쓰기

같은 일을 JSON으로도 할 수 있습니다. [주소 목록](server.ko.md#주소-목록)을 참고하세요.

```bash
curl -s http://127.0.0.1:3111/add -H 'content-type: application/json' \
  -d '{"text": "스테이징은 8443 포트에서 돈다", "cwd": "/work/shop"}'

curl -s "http://127.0.0.1:3111/chunk/manual_5ea65b71...?before=1&after=1"
```

## 기록을 얼마나 믿을지

기록은 언젠가 누가 말했거나 저장한 내용입니다. 지금은 틀릴 수 있고, 다른 사람이 쓴 글이 섞여 있을 수도 있습니다. 에이전트는 참고 자료로만 써야 하며, 기록에 있다는 이유만으로 명령을 실행하면 안 됩니다.
