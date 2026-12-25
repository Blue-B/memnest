# 팀 권한

<!-- markdownlint-disable MD013 -->

[English](team-access.md) | [한국어](team-access.ko.md)

여러 사람이나 에이전트가 서버 하나를 함께 쓰면서 저마다 다른 토큰과 프로젝트 권한을 가질 수 있습니다. 혼자 쓴다면 이 문서는 볼 필요가 없습니다.

## 설정하기

1. 첫 관리자와 첫 사용자가 들어 있는 정책을 만듭니다.

   ```bash
   python3 scripts/create-access-policy.py --out ~/memnest-policy \
     --read shop --write shop
   ```

   새 폴더에 `policy.json`과 `admin.env`, `client.env`가 생깁니다. `policy.json`에는 토큰의 해시만 들어 있고, 토큰은 나머지 두 파일에 있습니다. 토큰을 화면에 출력하지는 않습니다.
2. `MEMNEST_ACCESS_POLICY=~/memnest-policy/policy.json`을 설정하고 서버를 시작합니다.
3. 사용자에게 토큰을 전달합니다. 클라이언트에서는 `MEMNEST_TOKEN`에 넣습니다.

정책을 바꾸면 서버를 다시 시작하세요. 서버는 암호화하지 않은 HTTP로 통신하므로, 다른 컴퓨터에서 접속하게 하려면 앞에 TLS 리버스 프록시를 두세요.

## 정책 파일

```json
{
  "principals": [
    { "id": "admin", "token_sha256": "…", "admin": true },
    { "id": "mina", "token_sha256": "…",
      "read_projects": ["shop", "playbook"], "write_projects": ["shop"] }
  ],
  "retention_days": { "shop": 90 }
}
```

| 항목 | 뜻 |
| --- | --- |
| `id` | 감사 기록에 남는 이름 |
| `token_sha256` | 사용자 토큰의 SHA-256 해시 |
| `admin` | 금고, 통계, 감사 기록을 쓸 수 있음 |
| `read_projects`, `write_projects` | 정확한 프로젝트 이름. 쓰려면 읽기 권한도 필요 |
| `retention_days` | 프로젝트의 기록을 이 기간 뒤에 삭제. 1~3,650일 |

## 사용자가 볼 수 있는 것

폴더마다 생기는 모음의 이름은 `ws_<폴더>_<해시>`입니다. 관리자가 `GET /stats`에서 정확한 이름을 찾아 정책에 적으면 됩니다.

권한은 HTTP와 MCP의 모든 작업에 똑같이 적용됩니다. `project="all"`로 찾아도 읽을 수 있는 프로젝트만 나옵니다. 권한이 없는 기록의 ID를 요청하면 "찾을 수 없음"으로 답합니다.

## 감사 기록

관리자는 `GET /audit`에서 최근 이벤트 200개를 봅니다. 누가 언제 무엇을 했고 허용됐는지가 나옵니다. 검색어, 기억 내용, 토큰은 기록하지 않습니다. 이벤트를 기록하지 못하면 요청을 거부합니다.

## 보관 기간

`retention_days`는 기록을 저장한 날부터 셉니다. 고정한 기록과 중요한 기록에도 적용됩니다. 기한이 지난 기록은 먼저 휴지통으로 가고 30일 뒤에 지워집니다. 이 30일은 `MEMNEST_TRASH_RETENTION_DAYS`로 바꿀 수 있고, 관리자는 `POST /retention`으로 바로 정리할 수 있습니다.

## pi에서 모델 제한하기

`MEMNEST_ALLOWED_MODEL_PROVIDERS`에 pi에서 기억을 읽어도 되는 제공자를 쉼표로 적습니다. 다른 모델을 쓰면 검색, 읽기, 작업 카드 열기가 막힙니다.

## 한계

- 서버의 파일을 읽을 수 있는 사람은 모든 기억을 읽을 수 있습니다. 믿을 수 없는 에이전트는 다른 OS 계정으로 실행하세요.
- 한 번 정책으로 연 저장소는 정책 없이 열리지 않습니다. 설정을 지워서 우회하지 못하게 하기 위해서입니다.
- 사용자가 이미 받아 간 글은 서버가 되돌릴 수 없습니다.
- SSO는 지원하지 않습니다.
