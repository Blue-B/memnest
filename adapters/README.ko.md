# 다른 에이전트 연결하기

<!-- markdownlint-disable MD013 -->

[English](README.md) | [한국어](README.ko.md)

Claude Code, Codex, Cursor, pi는 [설치 프로그램](../docs/install.ko.md)이 연결합니다. 이 문서는 그 밖의 에이전트를 위한 것입니다.

## MCP

MCP를 지원하는 클라이언트는 코드를 만들지 않아도 됩니다. 실행 중인 서비스에 연결하세요.

```json
{
  "mcpServers": {
    "memnest": { "url": "http://127.0.0.1:3111/mcp" }
  }
}
```

Claude Code에 직접 넣으려면 `claude mcp add --scope user --transport http memnest http://127.0.0.1:3111/mcp`를 실행하세요. 설정 파일에 적을 때는 `url` 옆에 `"type": "http"`도 있어야 합니다.

프로세스를 직접 띄우는 방식만 지원하는 클라이언트는 stdio를 씁니다.

```json
{
  "mcpServers": {
    "memnest": {
      "command": "/absolute/path/to/memnest",
      "args": ["--mcp", "--data-dir", "/home/you/.memnest"]
    }
  }
}
```

stdio 프로세스는 데이터 폴더를 혼자 차지합니다. 서비스나 다른 stdio 클라이언트와 함께 쓸 수 없으니 되도록 첫 번째 방식을 쓰세요.

## 훅

프롬프트를 보낼 때 명령을 실행할 수 있는 에이전트라면 `memnest hook`으로 [작업 카드](../docs/task-cards.ko.md)를 쓸 수 있습니다. 표준 입력으로 이벤트 JSON을 읽고, 프롬프트에 붙일 글을 출력합니다. 서버가 꺼져 있으면 아무것도 출력하지 않습니다.

## 대화 수집

`memnest watch`는 Claude Code, Codex, pi 형식의 세션 파일에서 대화를 수집합니다. 같은 형식의 파일이 다른 폴더에 있으면 `--path`로 추가하세요.

## 어댑터 만들기

어댑터는 MCP를 지원하지 않는 에이전트에만 필요합니다. [HTTP API](../docs/tools.ko.md#http로-쓰기)를 쓰면 됩니다. `adapters/generic-http/`는 의존성이 없는 작은 예제이고, 한 줄에 JSON 객체 하나씩 읽습니다.

```bash
printf '%s\n' \
  '{"type":"health"}' \
  '{"type":"remember","cwd":"/work/demo","memory_kind":"fact","text":"Deploy uses port 8320"}' \
  '{"type":"search","cwd":"/work/demo","query":"deploy port"}' \
  | node adapters/generic-http/memnest-adapter.mjs
```

`MEMNEST_URL`, `MEMNEST_TOKEN`, `MEMNEST_ADAPTER`, `MEMNEST_TIMEOUT_MS`(기본 3,000)를 읽습니다. 테스트는 `node adapters/generic-http/test.mjs`로 돌립니다.

어댑터를 기여하려면 다음을 지켜 주세요.

1. 저장할 때마다 `adapter`와 `adapter_version`을 보냅니다.
2. 대화는 보내지 않습니다. `memnest watch`가 하는 일이라 두 번 저장됩니다.
3. 오류 메시지를 기록하기 전에 비밀번호와 키를 지웁니다.
4. 요청에 시간 제한을 두고, 종료할 때 남은 저장을 끝냅니다.
5. 에이전트 없이 돌릴 수 있는 테스트를 넣습니다.
