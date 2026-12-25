# 아키텍처

<!-- markdownlint-disable MD013 MD033 -->

[English](architecture.md) | [한국어](architecture.ko.md)

memnest는 Rust 프로그램 하나이고, 프로세스 두 개로 돌아갑니다. 서버는 모든 데이터를 관리하고 에이전트의 요청에 답합니다. 수집기는 에이전트가 남기는 세션 파일을 읽어 새 메시지를 서버에 보냅니다.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/architecture.ko-dark.svg">
    <img src="assets/architecture.ko-light.svg" alt="에이전트는 MCP나 HTTP로 memnest 서버에 접속하고, memnest watch는 세션 파일의 새 메시지를 서버에 보낸다. 서버는 모든 것을 ~/.memnest에 저장하고 하루에 한 번 백업한다." width="960">
  </picture>
</p>

자세한 내용은 세 문서로 나눴습니다.

- [검색](search.ko.md): 임베딩, kNN, BM25, 두 결과를 하나로 합치는 방법
- [서버](server.ko.md): 통신 방식, 접근 제어, 뒤에서 도는 작업
- [저장소](storage.ko.md): 무엇이 어디에 저장되는지, 금고를 어떻게 암호화하는지

## 구성 요소

| 구성 요소 | 하는 일 | 소스 |
| --- | --- | --- |
| `memnest` | 서버. HTTP API, MCP, 검색, 저장 | `core/src/server/` |
| `memnest watch` | Claude Code, Codex, pi의 세션 파일을 따라감 | `core/src/watch.rs` |
| `memnest hook` | 프롬프트를 보낼 때 Claude Code와 Codex에 작업 카드를 전달 | `core/src/hook.rs` |
| `memnest search` | 서버 없이 세션 파일을 직접 검색 | `core/src/watch/search.rs` |
| `pi-extension/` | pi용 도구와 명령 | `pi-extension/src/` |
| 게이트웨이 | 웹 AI가 공개 주소로 기억을 읽게 함 | `scripts/mcp-readonly-gateway.mjs` |

## 메시지가 답이 되기까지

1. 에이전트와 대화합니다. 에이전트는 평소처럼 대화를 자기 세션 파일에 기록합니다.
2. 5초쯤 안에 `memnest watch`가 새로 추가된 줄을 읽어 화면에 보이는 메시지만 서버로 보냅니다. 추론 과정, 도구 출력, 이미지는 보내지 않습니다.
3. 서버는 비밀번호나 키처럼 보이는 부분을 가리고, 임베딩을 계산하고, SQLite에 저장합니다. 이어서 검색 색인을 갱신합니다.
4. 나중에 연결된 에이전트가 `memory_search`를 부릅니다. 서버는 질문을 의미와 단어로 각각 비교하고, 두 결과를 합쳐 가장 잘 맞는 기록 3개를 ID와 함께 돌려줍니다.
5. 에이전트는 그 기록으로 답하거나, `memory_get`으로 전체 글을 엽니다.

## 설계 결정

### 모든 처리를 내 컴퓨터에서 합니다

저장소에는 결정과 사적인 대화가 들어 있습니다. 그래서 임베딩 모델도 로컬에서 돌립니다. 저장하거나 검색할 때 컴퓨터 밖으로 나가는 요청이 없습니다.

### 원문을 그대로 둡니다

대화를 요약하거나 고쳐 쓰지 않습니다. 요약하다가 정작 중요한 한 문장이 빠질 수 있고, 모델과 제공자와 비용도 필요해집니다. 작업 카드만 예외입니다. 카드는 그 일을 하는 에이전트가 쓰고, 원래 대화는 따로 남습니다.

### SQLite가 원본입니다

검색 색인은 `memory.db`에서 만들어집니다. 색인이 없어지거나 깨지면 다음에 시작할 때 서버가 다시 만듭니다.

### 에이전트마다 연동을 만들지 않고 세션 파일을 읽습니다

MCP는 도구 호출만 전달하고 대화 내용은 서버에 보여 주지 않습니다. 에이전트들이 이미 온전한 세션 파일을 남기므로 수집기 하나로 모두 처리합니다.

### 훅 때문에 작업이 막히면 안 됩니다

`memnest hook`은 프롬프트를 보내는 순간에 실행됩니다. 서버가 꺼져 있으면 아무것도 출력하지 않고 정상 종료합니다.

### 프롬프트에 저절로 들어가는 것은 작업 카드뿐입니다

예전 버전은 관련 있어 보이는 기억을 프롬프트마다 넣었습니다. 한 달 동안 실제로 들어간 것은 세 번이었고 모두 질문과 상관없었습니다. 그래서 지금은 에이전트가 필요할 때 직접 검색합니다.
