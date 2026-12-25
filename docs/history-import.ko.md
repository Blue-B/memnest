# 지난 대화 가져오기

<!-- markdownlint-disable MD013 -->

[English](history-import.md) | [한국어](history-import.ko.md)

수집기는 처음 실행될 때 이미 있던 세션 파일은 끝에서부터 읽습니다. 그래서 그 전에 나눈 대화는 디스크에는 있어도 memnest에는 없습니다. 파일을 바로 검색하거나 memnest로 가져올 수 있습니다.

## 가져오지 않고 찾기

```bash
memnest search --all event_id
```

세션 파일을 직접 읽습니다. 단어로만 찾고 아무것도 바꾸지 않습니다.

## 가져오기

가져온 대화는 나중에 수집한 대화처럼 의미로도 찾을 수 있습니다. 먼저 미리 보기를 하세요.

```bash
memnest watch --path ~/.claude/projects --backfill --once --dry-run
```

개수가 맞아 보이면 `--dry-run`을 빼고 실행합니다.

```bash
memnest watch --path ~/.claude/projects --backfill --once
```

`--path`에는 파일이나 폴더를 넣고, 여러 번 쓸 수 있습니다. 파일이 원래 있던 위치를 절대 경로로 적으세요. 서비스가 실행 중이어야 하며, 메시지마다 임베딩을 계산하므로 대화가 많으면 오래 걸립니다.

| 에이전트 | 세션 파일 위치 |
| --- | --- |
| Claude Code | `~/.claude/projects` |
| Codex | `~/.codex/sessions` |
| pi | `~/.pi/agent/sessions` |

## 결과 읽기

| 항목 | 뜻 |
| --- | --- |
| `eligible_turns`, `eligible_chunks` | 파일에서 가져올 수 있는 메시지 수. 미리 보기는 이미 저장된 것인지 확인하지 않음 |
| `new_chunks` | 이번에 새로 저장한 기록 |
| `skipped_chunks` | 이미 있거나 전에 지워서 건너뛴 기록 |

두 번 실행해도 괜찮습니다. 이미 저장된 메시지는 건너뛰고, 지운 메시지는 되살아나지 않습니다. 중간에 멈췄다면 다시 실행하세요.

## 알아둘 점

- 화면에 보이는 메시지만 가져옵니다. 추론 과정, 도구 출력, 이미지는 빠집니다.
- 기록에는 대화한 날짜가 그대로 남습니다. 0.8.1 이하 버전은 가져온 날짜로 저장했습니다.
- 에이전트가 쓴 원래 위치에서 가져오세요. 다른 곳에 복사한 파일은 다른 대화로 보고 한 번 더 저장합니다.
- 실행 중인 수집기에는 영향이 없습니다.
