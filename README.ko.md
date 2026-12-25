<!-- markdownlint-disable MD013 MD033 MD041 -->

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.png">
    <img src="docs/assets/logo-light.png" alt="memnest" width="340">
  </picture>
</p>

<p align="center">코딩 에이전트들이 함께 쓰는 로컬 기억 저장소</p>

<p align="center">
  <a href="https://github.com/Blue-B/memnest/releases/latest"><img src="https://img.shields.io/github/v/release/Blue-B/memnest?label=release" alt="최신 릴리스"></a>
  <a href="https://github.com/Blue-B/memnest/actions/workflows/core-ci.yml"><img src="https://github.com/Blue-B/memnest/actions/workflows/core-ci.yml/badge.svg?branch=main" alt="Core CI"></a>
  <a href="https://www.npmjs.com/package/pi-memnest"><img src="https://img.shields.io/npm/v/pi-memnest?label=pi-memnest" alt="npm: pi-memnest"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Blue-B/memnest" alt="라이선스: MIT"></a>
</p>

<p align="center"><a href="#설치">설치</a> | <a href="#다른-도구와-비교">다른 도구와 비교</a> | <a href="#동작-방식">동작 방식</a> | <a href="docs/README.ko.md">문서</a></p>

<p align="center"><a href="README.md">English</a> | <b>한국어</b></p>

memnest는 Claude Code, Codex, pi와 나눈 대화를 내 컴퓨터에 저장하고, 어느 에이전트에서든 찾아볼 수 있게 합니다. 왜 그렇게 정했는지 물으면 몇 주 전 다른 도구에서 나눈 대화라도 그 내용을 찾아 답합니다.

<p align="center">
  <img src="docs/assets/session.ko.png" alt="Claude Code에 자동 회상을 왜 뺐는지 묻자 memnest를 불러 결정한 날짜와 이유를 답하는 화면" width="820">
  <br>
  <sub>실제 화면입니다. 2주 전 pi에서 내린 결정을 Claude Code가 설명합니다.</sub>
</p>

- 대화를 쓰인 그대로 저장하고, 비밀번호와 키만 가립니다. 모델로 먼저 요약하지 않으니 저장하는 데 돈이 들지 않고, 몇 달 뒤에도 원래 한 말을 볼 수 있습니다.
- 쓰던 언어로 물으면 됩니다. 따로 설정하지 않아도 단어와 의미로 함께 찾고, 한국어로 물어 영어로 나눈 대화도 찾습니다.
- Claude Code, Codex, pi의 모든 세션이 서버 하나를 같이 씁니다. 한쪽에서 정한 일을 다른 쪽에서 찾을 수 있고, 검색 모델도 세션마다 따로가 아니라 한 번만 메모리에 올라갑니다.
- 내 컴퓨터에 있는 Rust 실행 파일 하나와 SQLite 파일 하나로 돌아갑니다. 계정, API 키, Docker가 필요 없습니다.

## 설치

macOS(Apple Silicon)와 Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.sh | bash
```

Windows는 PowerShell에서 실행합니다.

```powershell
irm https://raw.githubusercontent.com/Blue-B/memnest/main/core/scripts/install.ps1 | iex
```

서비스를 시작하고 Claude Code, Codex, Cursor에 연결합니다. 설정 파일은 바꾸기 전에 모두 백업합니다. Codex에서는 `/hooks`를 열어 새 훅을 한 번 신뢰해야 합니다.

pi에는 확장을 설치합니다.

```bash
pi install npm:pi-memnest@0.8.0
```

처음 검색할 때 약 1.1GB인 임베딩 모델을 내려받습니다. 필요한 환경, 업그레이드, 다른 설치 방법은 [설치 문서](docs/install.ko.md)에 있습니다.

## 사용법

에이전트에게 평소처럼 말하면 됩니다.

> Jest를 왜 그만 쓰기로 했지? 그때 얘기 찾아줘.
>
> 금요일에는 배포 안 한다고 기억해 둬.
>
> 스테이징 포트 이제 8443이야. 예전 메모 고쳐줘.

에이전트가 `memory_search`, `memory_get`, `memory_remember`, `memory_update`, `memory_delete` 가운데 알맞은 도구를 씁니다. 결과마다 원래 기록의 ID가 붙어서 원문을 보여 달라고 할 수 있습니다.

검색은 지금 작업하는 폴더와 공용 모음인 `playbook`에서 합니다. 더 넓게 찾으려면 "모든 프로젝트에서 찾아줘"라고 하면 됩니다.

### 작업 카드

며칠씩 걸리는 일은 작업 카드로 만들어 달라고 하세요. 에이전트가 계획과 진행 상황을 적고, memnest는 내가 한 말을 원문 그대로 붙입니다. 다음 날 "마이그레이션 카드 이어서 하자"라고 하면 새 세션이나 다른 에이전트에서 이어집니다. [작업 카드 동작 방식](docs/task-cards.ko.md)

### 터미널에서 찾기

`memnest search`는 대화 파일을 직접 읽습니다. 서비스나 모델이 없어도 됩니다.

```bash
memnest search 결제 재시도        # 지금 폴더에서 나눈 대화
memnest search --all 결제 재시도  # 모든 폴더
```

## 지원하는 에이전트

| | 대화 저장 | 기억 도구 | 작업 카드 |
| --- | :---: | :---: | :---: |
| Claude Code | 예 | 예 | 예 |
| Codex | 예 | 예 | 예 |
| pi | 예 | 예 | 예 |
| Cursor 등 MCP 클라이언트 | 아니요 | 예 | 요청할 때 |
| 웹의 ChatGPT, Claude, Grok | 아니요 | 읽기 전용, [게이트웨이](docs/web-connectors.ko.md) 필요 | 아니요 |

## 다른 도구와 비교

많은 메모리 도구는 모델에게 대화를 읽히고, 모델이 쓴 메모를 저장합니다. memnest는 대화 자체를 저장합니다.

| | 저장하는 것 | 저장할 때 모델 호출 | 기본 검색 |
| --- | --- | :---: | --- |
| **memnest** | 대화 원문 | 없음 | 단어와 의미, 여러 언어 |
| [claude-mem](https://github.com/thedotmack/claude-mem) | 모델이 쓴 메모와 요약, 내 프롬프트 | 있음 | 단어와 의미, 여러 언어 |
| [Mem0](https://github.com/mem0ai/mem0) | 모델이 뽑은 사실 | 있음 | 의미. 단어는 추가 설치 |
| [Hindsight](https://github.com/hindsightai/hindsight) | 모델이 뽑은 사실 | 있음 | 단어, 의미, 그래프, 시간 |
| [MemPalace](https://github.com/MemPalace/mempalace) | 대화 원문 | 없음 | 의미. 기본은 영어 모델 |
| [Atuin Threads](https://docs.atuin.sh/latest/ai/threads/) | 대화와 도구 호출 원문 | 없음 | 단어 |
| [deja-vu](https://github.com/vshulcz/deja-vu) | 세션 파일의 색인 | 없음 | 단어 |

<sub>2026년 12월 25일에 각 프로젝트의 공식 문서에서 확인했습니다. 대부분 설정으로 바꿀 수 있습니다.</sub>

모델 제공자 없이 돌아가는 도구들에 같은 글을 넣고, 에이전트가 쓰는 방식 그대로 칸마다 질문 300개를 물었습니다. 맞는 대화가 처음 다섯 결과 안에 나온 비율입니다.

| | 영어 글을 영어로 | 한국어 글을 한국어로 | 영어 글을 한국어로 |
| --- | :---: | :---: | :---: |
| **memnest** | 99% | 91% | 83% |
| MemPalace, 설치할 때 다국어 모델을 고른 경우 | 97% | 90% | 91% |
| MemPalace, 기본 모델 | 98% | 4% | 11% |
| Atuin Threads | 86% | 56% | 8% |
| deja-vu | 82% | 61% | 5% |

에이전트 세션을 열 개 열었을 때 memnest는 열 개가 동시에 검색하는 동안 0.9GB, 쉴 때 0.05GB를 썼습니다. MemPalace는 세션마다 서버를 띄워서 1.8GB, 다국어 모델로는 4.3GB를 썼습니다. deja-vu는 0.2GB였습니다. [측정 방법](docs/benchmarks.ko.md#다른-도구와-비교)

며칠씩 걸리는 일을 이어 가는 [작업 카드](docs/task-cards.ko.md)와 비밀번호를 넣는 암호화 금고도 있습니다.

다른 도구가 더 맞는 경우도 있습니다. claude-mem과 Hindsight는 새 세션마다 지난 내용을 알아서 넣어 주지만, memnest는 작업 카드만 그렇게 합니다. 영어 글을 한국어로 찾는 일은 다국어 모델을 고른 MemPalace가 더 잘합니다. Atuin은 도구 출력까지 저장하고 컴퓨터끼리 동기화합니다. deja-vu는 에이전트 55종의 세션을 읽습니다. memnest에는 웹 화면과 클라우드 동기화가 없습니다.

## 동작 방식

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture.ko-dark.svg">
    <img src="docs/assets/architecture.ko-light.svg" alt="에이전트는 MCP나 HTTP로 memnest 서버에 접속하고, memnest watch가 새 메시지를 보내며, 모두 ~/.memnest에 저장된다" width="960">
  </picture>
</p>

`memnest watch`는 에이전트가 남기는 세션 파일을 따라가며 화면에 보이는 메시지만 저장합니다. 추론 과정과 도구 출력은 저장하지 않습니다. 메시지는 쓰인 그대로 두고 키워드와 의미로 각각 색인하므로, 정확한 포트 번호도 다르게 표현한 문장도 찾을 수 있습니다.

전체 구조는 [아키텍처](docs/architecture.ko.md)에 있습니다. [검색](docs/search.ko.md)에서는 임베딩, kNN, BM25를, [서버](docs/server.ko.md)에서는 통신 방식과 접근 제어를, [저장소](docs/storage.ko.md)에서는 무엇이 어디에 저장되고 금고를 어떻게 암호화하는지 설명합니다.

LongMemEval-S에서 답이 든 대화가 처음 다섯 결과 안에 나온 비율은 98%였습니다(0.6.0 버전). 측정 방법과 한계는 [벤치마크](docs/benchmarks.ko.md)에 있습니다.

## 개인정보

데이터는 `~/.memnest`에만 저장되고 서버는 따로 설정하지 않는 한 `127.0.0.1`에서만 접속을 받습니다. 에이전트가 읽은 기억은 다른 파일을 열 때와 마찬가지로 그 에이전트의 모델 제공자에게 전송됩니다. 기억은 암호화하지 않으므로 비밀번호와 토큰은 내장 암호화 금고에 넣으세요. 하루에 한 번 백업해 최신 하나를 `~/.memnest.backups`에 둡니다. [보안](SECURITY.ko.md)

## 문서

- [설치](docs/install.ko.md)와 [설정](docs/configuration.ko.md)
- [작업 카드](docs/task-cards.ko.md)
- [지난 대화 가져오기](docs/history-import.ko.md)
- [백업, 정리, 문제 해결](docs/operations.ko.md)
- [기억 도구](docs/tools.ko.md): 에이전트와 스크립트용
- [아키텍처](docs/architecture.ko.md)

웹 연결, 팀 권한, 변경 이력까지 모두 보려면 [전체 문서](docs/README.ko.md)로 가세요.

## 기여

버그 신고와 풀 리퀘스트를 환영합니다. 먼저 돌려 볼 검사는 [CONTRIBUTING.ko.md](CONTRIBUTING.ko.md)에 있습니다.

## 라이선스

[MIT](LICENSE)
