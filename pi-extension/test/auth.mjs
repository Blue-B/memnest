#!/usr/bin/env node

import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

process.env.MEMNEST_AUTOLOG = "1";
delete process.env.MEMNEST_AUTOCONTEXT_MODE;
delete process.env.MEMNEST_EXPOSE_SECRET_TOOLS;
process.env.MEMNEST_TOKEN = "test-token";
process.env.MEMNEST_URL = "http://127.0.0.1:3111";

const requests = [];
globalThis.fetch = async (url, init = {}) => {
	requests.push({ url: String(url), init });
	const body = String(url).endsWith("/health")
		? '{"status":"ok","data_dir":"/tmp/memnest"}'
		: String(url).endsWith("/search") ? '{"results":[]}'
		: '{"total_chunks":7,"operations":{"searches_since_start":3,"average_search_ms":137.4,"max_search_ms":171,"failed_jobs":0}}';
	return new Response(body, { status: 200 });
};

const hooks = new Map();
const commands = new Map();
const pi = {
	registerTool() {},
	registerCommand(name, command) {
		commands.set(name, command);
	},
	on(name, handler) {
		const list = hooks.get(name) ?? [];
		list.push(handler);
		hooks.set(name, list);
	},
};

const here = dirname(fileURLToPath(import.meta.url));
const bundle = join(here, "..", "dist", "index.mjs");
const extension = await import(`${bundle}?auth-test`);
extension.default(pi);

// The task-card compaction hook restores context only; it must not log the transcript.
assert.equal(hooks.get("session_compact")?.length, 1);
await hooks.get("session_compact")[0]({ compactionEntry: { id: "compact" }, willRetry: true }, {});
const autologHooks = [
	"input",
	"message_end",
	"tool_execution_end",
	"agent_end",
	"session_shutdown",
];
assert.ok(
	autologHooks.every((name) => !hooks.has(name)),
	"AutoLog hooks must stay absent even when MEMNEST_AUTOLOG=1",
);
assert.equal(
	requests.filter((request) => request.url.endsWith("/add")).length,
	0,
	"extension registration must not write transcript data",
);

// The wake-up hook asks the core to load its model and brings nothing into the prompt.
const sentBefore = requests.length;
assert.equal(await hooks.get("before_agent_start")[1]({ prompt: "private words" }, {}), undefined);
assert.deepEqual(requests.slice(sentBefore).map(({ url, init }) => [new URL(url).pathname, init.body]), [["/warm", "{}"]]);

const command = commands.get("memnest");
assert.ok(command, "/memnest command should register");
const notices = [];
await command.handler("", {
	ui: {
		setStatus() {},
		notify(message) {
			notices.push(message);
		},
	},
});
assert.match(notices[0], /Memories: 7/);
assert.match(notices[0], /Data: \/tmp\/memnest/);
assert.doesNotMatch(notices[0], /Autocontext/);
assert.match(notices[0], /Vault tools: hidden/);
assert.match(notices[0], /Task cards: 0 active\nOpen in this session: none\n/, "status shows task cards in plain words");
assert.match(notices[0], /MEMNEST_EXPOSE_SECRET_TOOLS=1/);
assert.match(notices[0], /restart pi/);
// The HTML dashboard is gone, so status must never advertise that dead link.
assert.doesNotMatch(
	notices[0],
	/dashboard/i,
	"status must not advertise the removed dashboard",
);
// Latency comes from /stats operations and the average is rounded for display.
assert.match(notices[0], /Searches: 3, avg 137 ms, max 171 ms/);
assert.ok(
	requests
		.filter((request) => /\/(health|stats)$/.test(request.url))
		.every(
			(request) => request.init.headers.authorization === "Bearer test-token",
		),
	"health and stats requests should carry bearer auth",
);

console.log("pi auth, command, and no-AutoLog assertions passed");
