# Connecting another agent

<!-- markdownlint-disable MD013 -->

[English](README.md) | [한국어](README.ko.md)

Claude Code, Codex, Cursor and pi are set up by the [installer](../docs/install.md). This page is for everything else.

## MCP

Any client that speaks MCP can use memnest without extra code. Point it at the running service:

```json
{
  "mcpServers": {
    "memnest": { "url": "http://127.0.0.1:3111/mcp" }
  }
}
```

For Claude Code by hand: `claude mcp add --scope user --transport http memnest http://127.0.0.1:3111/mcp`. Its settings file also needs `"type": "http"` next to the `url`.

A client that can only start its own process uses stdio:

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

A stdio process takes the data directory for itself. It cannot run next to the service or next to a second stdio client, so prefer the first form.

## Hooks

If the agent can run a command when you send a prompt, `memnest hook` adds [task cards](../docs/task-cards.md). It reads the event as JSON from standard input and prints the text to add. If the server is down it prints nothing.

## Conversations

`memnest watch` captures conversations from session files in the formats of Claude Code, Codex and pi. Another folder with one of these formats can be added with `--path`.

## Writing an adapter

An adapter is only needed for an agent without MCP. Use the [HTTP API](../docs/tools.md#over-http). `adapters/generic-http/` is a small example without dependencies that reads one JSON object per line:

```bash
printf '%s\n' \
  '{"type":"health"}' \
  '{"type":"remember","cwd":"/work/demo","memory_kind":"fact","text":"Deploy uses port 8320"}' \
  '{"type":"search","cwd":"/work/demo","query":"deploy port"}' \
  | node adapters/generic-http/memnest-adapter.mjs
```

It reads `MEMNEST_URL`, `MEMNEST_TOKEN`, `MEMNEST_ADAPTER` and `MEMNEST_TIMEOUT_MS` (3,000 by default). Its test runs with `node adapters/generic-http/test.mjs`.

If you want to contribute an adapter:

1. Send `adapter` and `adapter_version` with every write.
2. Do not post conversations. `memnest watch` does that, and they would be stored twice.
3. Remove credentials from error messages before logging them.
4. Set a time limit on requests and finish pending writes on exit.
5. Include a test that runs without the agent.
