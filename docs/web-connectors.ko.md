# 웹 AI에 연결하기

<!-- markdownlint-disable MD013 -->

[English](web-connectors.md) | [한국어](web-connectors.ko.md)

웹의 ChatGPT, Claude, Grok은 각 회사 서버에서 돌아가므로 내 컴퓨터의 `127.0.0.1`에 접속할 수 없습니다. 기억을 읽게 하려면 공개 HTTPS 주소와, 읽기만 허용하는 작은 게이트웨이가 필요합니다. 내 컴퓨터에서 쓰는 에이전트에는 필요 없습니다.

정말 연결할지 먼저 생각해 보세요. 검색 결과는 모두 그 회사로 전송되고, 주소를 아는 사람은 게이트웨이가 허용한 내용을 읽을 수 있습니다. 주소가 곧 비밀번호입니다.

## 1. 게이트웨이 시작하기

Node.js와 memnest 저장소 사본이 필요합니다.

```bash
export MEMNEST_GATEWAY_SECRET="$(head -c 24 /dev/urandom | base64 | tr -d '=+/')"
echo "$MEMNEST_GATEWAY_SECRET"
node scripts/mcp-readonly-gateway.mjs
```

게이트웨이는 `127.0.0.1:3113`에서 요청을 받습니다. `memory_search`와 `memory_get`만 전달하고, 쓰거나 지우거나 금고를 여는 도구는 거부합니다.

## 2. 공개 주소 만들기

터널 프로그램은 아무거나 써도 됩니다. 예를 들면 다음 중 하나입니다.

```bash
tailscale funnel --bg http://127.0.0.1:3113
cloudflared tunnel --url http://localhost:3113
ngrok http 3113
```

연결 주소는 공개 호스트, 비밀값, `/mcp`를 이어 붙인 것입니다.

```text
https://<공개 호스트>/<비밀값>/mcp
```

바깥에서 접속되는지 확인하세요.

```bash
curl -s -X POST "https://<공개 호스트>/<비밀값>/mcp" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}'
```

도구가 정확히 두 개 나와야 합니다.

## 3. AI에 추가하기

| AI | 위치 | 인증 |
| --- | --- | --- |
| ChatGPT | `chatgpt.com/plugins`에서 더하기 버튼, "Add custom MCP server" | No authentication |
| Claude | Customize, Connectors에서 커스텀 커넥터 추가 | No sign in |
| Grok | `grok.com/connectors`에서 New Connector, Custom | 화면이 묻는 대로 |

그다음 내 기억에만 답이 있는 질문을 해 보세요. 도구를 부르지 않고 답했다면 memnest를 쓴 것이 아닙니다.

ChatGPT는 2026년 10월에 실제 검색까지 확인했습니다. Claude와 Grok은 각 회사 안내를 따라 적었으며 계정으로 시험하지는 않았습니다.

## 설정

| 변수 | 기본값 | 뜻 |
| --- | --- | --- |
| `MEMNEST_GATEWAY_SECRET` | 꼭 필요 | 주소에 들어가는 비밀값. 24자 이상 |
| `MEMNEST_GATEWAY_PORT` | `3113` | 로컬 포트 |
| `MEMNEST_GATEWAY_TOOLS` | `memory_search,memory_get` | 보여 줄 도구. 쓰기 도구는 적어도 거부 |
| `MEMNEST_URL` | `http://127.0.0.1:3111` | memnest 서버 |
| `MEMNEST_TOKEN` | 없음 | 서버가 토큰을 요구할 때 보낼 값 |

## 위험

- 예전 대화에 [가리기](storage.ko.md#비밀번호-가리기)가 알아보지 못한 비밀번호가 있을 수 있고, 검색 결과로 나올 수 있습니다.
- 기록 안에 그것을 읽는 모델을 속이려는 글이 들어 있을 수 있습니다.
- 게이트웨이는 모든 프로젝트를 열어 줍니다. 일부만 열려면 [팀 권한](team-access.ko.md)을 설정하고, 그 프로젝트만 읽을 수 있는 사용자의 토큰을 게이트웨이에 넣으세요.

## 끄기

게이트웨이와 터널을 멈추면 됩니다. 주소가 새어 나갔다면 비밀값을 새로 만들어 게이트웨이를 다시 시작하세요.
