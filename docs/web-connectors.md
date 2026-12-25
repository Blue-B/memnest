# Web connectors

<!-- markdownlint-disable MD013 -->

[English](web-connectors.md) | [한국어](web-connectors.ko.md)

ChatGPT, Claude and Grok on the web run on their providers' servers and cannot reach `127.0.0.1`. To let them read your memory you need a public HTTPS address and a small gateway that allows reading only. Agents on your own computer do not need any of this.

Think about whether you want it first. The provider receives everything a search returns, and anyone who has the address can read whatever the gateway allows. The address is a password.

## 1. Start the gateway

You need Node.js and a copy of the memnest repository.

```bash
export MEMNEST_GATEWAY_SECRET="$(head -c 24 /dev/urandom | base64 | tr -d '=+/')"
echo "$MEMNEST_GATEWAY_SECRET"
node scripts/mcp-readonly-gateway.mjs
```

The gateway listens on `127.0.0.1:3113`. It passes on `memory_search` and `memory_get` and refuses tools that write, delete or open the vault.

## 2. Give it a public address

Use any tunnel, for example one of these:

```bash
tailscale funnel --bg http://127.0.0.1:3113
cloudflared tunnel --url http://localhost:3113
ngrok http 3113
```

Your connector address is the public host, the secret and `/mcp`:

```text
https://<public host>/<secret>/mcp
```

Test it from outside:

```bash
curl -s -X POST "https://<public host>/<secret>/mcp" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}'
```

The answer should list exactly two tools.

## 3. Add it to the assistant

| Assistant | Where | Authentication |
| --- | --- | --- |
| ChatGPT | `chatgpt.com/plugins`, plus button, "Add custom MCP server" | No authentication |
| Claude | Customize, Connectors, add a custom connector | No sign in |
| Grok | `grok.com/connectors`, New Connector, Custom | whatever the page asks for |

Then ask something that only your memory can answer. If the assistant replies without calling a tool, it did not use memnest.

The ChatGPT connection was tested with real searches in October 2026. The Claude and Grok steps follow their documentation and have not been tried with an account.

## Settings

| Variable | Default | Meaning |
| --- | --- | --- |
| `MEMNEST_GATEWAY_SECRET` | required | The secret part of the address, at least 24 characters |
| `MEMNEST_GATEWAY_PORT` | `3113` | Local port |
| `MEMNEST_GATEWAY_TOOLS` | `memory_search,memory_get` | Tools to offer. Writing tools are refused even if listed. |
| `MEMNEST_URL` | `http://127.0.0.1:3111` | The memnest server |
| `MEMNEST_TOKEN` | none | Token for the server, if it needs one |

## Risks

- Old conversations can contain a password that [redaction](storage.md#redaction) did not recognize. A search can return it.
- A record can contain text written to manipulate the model that reads it.
- The gateway gives access to all projects. To share only some of them, set up [team access](team-access.md) and give the gateway the token of a user who can read just those.

## Turning it off

Stop the gateway and the tunnel. To lock out an address that got around, start the gateway with a new secret.
