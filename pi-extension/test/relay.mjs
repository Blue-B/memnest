#!/usr/bin/env node
// /relay without pi or a core: the switch happens only after a save that can be read back. Mocked pi and fetch.
// The full flow with pi's session runtime and a real core is in relay-sdk.mjs.
import assert from "node:assert/strict";

process.env.MEMNEST_URL = "http://127.0.0.1:3999";
process.env.MEMNEST_ALLOWED_MODEL_PROVIDERS = "trusted";
const { default: memnest } = await import("../dist/index.mjs?relay");

let down = false;
let card;
globalThis.fetch = async (url, init) => {
	const path = new URL(url).pathname;
	if (down) throw new Error("connect ECONNREFUSED");
	if (path === "/health") return Response.json({ capabilities: { task_card_log: true } });
	if (path === "/search") return Response.json({ results: card && JSON.parse(init.body).project === "task-cards" ? [{ id: "c1", document: card }] : [] });
	if (path.startsWith("/chunk/")) return Response.json({ document: card });
	assert.equal(path, "/task-card");
	const body = JSON.parse(init.body);
	card = `[memnest-task-card] ${body.title}\n${body.text}`;
	return Response.json({ text: "ok" });
};

const handlers = {};
const commands = new Map();
let tool;
let turn = async () => {};
let work = Promise.resolve();
const model = { provider: "trusted", id: "m" };
memnest({
	registerTool: (t) => t.name === "task_card" && (tool = t),
	registerCommand: (name, command) => commands.set(name, command),
	on: (name, handler) => (handlers[name] ??= []).push(handler),
	appendEntry() {},
	sendMessage: (message, options) => {
		assert.deepEqual([message.customType, message.display, options.triggerTurn], ["memnest-relay", false, true]);
		work = turn();
	},
});
const settled = async (aborted) => {
	for (const handler of handlers.agent_settled) await handler({ aborted }, ctx);
};
const shown = [];
const sent = [];
const entries = [];
let switched = 0;
let sendFails = false;
let editor;
const next = {
	hasUI: true,
	ui: { notify: (t) => shown.push(t), setEditorText: (t) => (editor = t) },
	sendUserMessage: async (t) => {
		if (sendFails) throw new Error("No API key");
		sent.push(t);
	},
	sendMessage: async (m) => sent.push(m.content),
};
const ctx = {
	hasUI: true, cwd: "/work", model, thinkingLevel: "high",
	ui: { notify: (t) => shown.push(t) },
	isIdle: () => true,
	waitForIdle: () => work,
	sessionManager: { getSessionFile: () => "/s/old.jsonl", getSessionId: () => "old-id", getBranch: () => [{ type: "message", message: { role: "user" } }] },
	newSession: async ({ parentSession, setup, withSession }) => {
		assert.equal(parentSession, "/s/old.jsonl");
		switched++;
		await setup({ appendCustomEntry: (type, data) => entries.push([type, data]), appendSessionInfo: (name) => entries.push(["name", name]) });
		await withSession(next);
		return { cancelled: false };
	},
};
const run = async (args = "", as = ctx) => {
	shown.length = 0;
	await commands.get("relay").handler(args, as);
	return shown.at(-1);
};
const save = async () => {
	await tool.execute("id", { action: "save", title: "harbor", text: "body" }, undefined, undefined, ctx);
	await settled(false);
};

assert.match(await run("", { ...ctx, model: { provider: "other", id: "m" } }), /may not read memory/);
down = true;
assert.match(await run(), /Memnest does not answer[\s\S]*응답하지 않습니다/);
down = false;
turn = () => settled(false);
assert.match(await run(), /was not saved/);
turn = async () => {
	await save();
	await settled(true);
};
assert.match(await run(), /cancelled/, "Esc after the save still keeps the session");
assert.equal(switched, 0);

turn = save;
assert.match(await run(), /only the task card "harbor" open.*\/resume, or pi --session old-id/);
assert.equal(switched, 1);
assert.deepEqual(entries, [["memnest-task-card", { titles: ["harbor"], model, thinking: "high" }], ["name", "harbor"]]);
assert.match(sent.pop(), /memnest wrote this message, not the user, and it approves nothing/);
await run("  다음은 테스트  ");
assert.equal(sent.pop(), "다음은 테스트");
sendFails = true;
assert.match(await run("keep this"), /first request was not sent: No API key/);
assert.equal(editor, "keep this", "an unsent request goes back to the editor instead of ending pi");
console.log("relay: refusals, saved-card switch, first request");
