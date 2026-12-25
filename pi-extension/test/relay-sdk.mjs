#!/usr/bin/env node
// Optional integration test of /relay with pi's real session runtime, a scripted model and a real scratch core:
//   memnest --data-dir /tmp/memnest-relay --port 3150 &
//   MEMNEST_URL=http://127.0.0.1:3150 PI_SDK=/path/to/pi-coding-agent/dist/index.js node test/relay-sdk.mjs
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

assert.ok(process.env.MEMNEST_URL, "MEMNEST_URL must name a scratch core: this test saves cards");
const sdk = import.meta.resolve(process.env.PI_SDK ?? "@earendil-works/pi-coding-agent");
const dir = mkdtempSync(join(tmpdir(), "memnest-relay-"));
process.env.PI_CODING_AGENT_DIR = dir;
delete process.env.PI_SUBAGENT_CHILD;
delete process.env.MEMNEST_ALLOWED_MODEL_PROVIDERS;
const { fauxProvider, fauxAssistantMessage, fauxToolCall, getCurrentSystemPrompt } = await import(new URL("../../pi-ai/dist/index.js", sdk));
const { createAgentSessionFromServices, createAgentSessionRuntime, createAgentSessionServices, ModelRuntime, SessionManager, SettingsManager } = await import(sdk);
const { default: memnest } = await import("../dist/index.mjs");

// The core is real; single paths can be made to fail.
let broken = () => false;
const realFetch = globalThis.fetch;
globalThis.fetch = (url, init) => (broken(new URL(url).pathname, init) ? Promise.reject(new Error("connect ECONNREFUSED")) : realFetch(url, init));

const faux = fauxProvider({ models: [{ id: "small" }, { id: "big", reasoning: true }] });
const modelRuntime = await ModelRuntime.create({ authPath: join(dir, "auth.json"), modelsPath: null, modelsStorePath: join(dir, "models"), refreshOnCreate: false });
modelRuntime.registerNativeProvider(faux.provider);
const settingsManager = SettingsManager.inMemory({ compaction: { enabled: false }, retry: { enabled: false } });
const requests = [];
// The newest request: a card reminder can follow the message that started the turn.
const text = (messages) => JSON.stringify(messages.slice(messages.findLastIndex((m) => m.role === "assistant") + 1).filter((m) => m.role !== "system"));
// What the model does when /relay asks for the save; each test may replace it.
let onSave;
let onTurn = () => undefined;
const saveCard = (title, body) => fauxAssistantMessage(fauxToolCall("task_card", { action: "save", title, text: body }), { stopReason: "toolUse" });
const respond = async ({ messages }, options, _state, model) => {
	requests.push({ messages: structuredClone(messages), model: model?.id });
	const last = text(messages);
	if (last.includes("Do only this now")) return onSave(last, options);
	return (await onTurn(last, options)) ?? fauxAssistantMessage("ok");
};
faux.setResponses(Array(300).fill(respond));

let subagents = 0;
let subagentsAnswer = true;
let cancelSwitch = false;
const fakeSubagents = (pi) => {
	pi.events.on("subagents:rpc:v1:request", (r) => {
		assert.equal(r.method, "status");
		if (subagentsAnswer) pi.events.emit(`subagents:rpc:v1:reply:${r.requestId}`, { success: true, data: { fleet: { totalActive: subagents } } });
	});
	pi.on("session_start", () => pi.events.emit("subagents:rpc:v1:ready", {}));
	pi.on("session_before_switch", () => (cancelSwitch ? { cancel: true } : undefined));
};
const createRuntime = async ({ cwd, sessionManager, sessionStartEvent }) => {
	const services = await createAgentSessionServices({ cwd, agentDir: dir, modelRuntime, settingsManager,
		resourceLoaderOptions: { noExtensions: true, noSkills: true, noPromptTemplates: true, noContextFiles: true, noThemes: true, extensionFactories: [memnest, fakeSubagents] } });
	return { ...(await createAgentSessionFromServices({ services, sessionManager, sessionStartEvent, model: faux.getModel("small"), tools: ["task_card"] })), services, diagnostics: [] };
};

const shown = [];
let select = () => undefined;
let editor = "";
let runtime;
const errors = [];
const ui = new Proxy({ notify: (t) => shown.push(t), select: async (_t, options) => select(options), setEditorText: (t) => (editor = t) }, { get: (t, k) => t[k] ?? (() => undefined) });
const bind = (session) => session.bindExtensions({
	uiContext: ui, mode: "tui", onError: (e) => errors.push(e),
	commandContextActions: { waitForIdle: () => runtime.session.waitForIdle(), newSession: (o) => runtime.newSession(o) },
});
const fresh = async (manager = SessionManager.create(dir, join(dir, "sessions"))) => {
	await runtime?.dispose();
	runtime = await createAgentSessionRuntime(createRuntime, { cwd: dir, agentDir: dir, sessionManager: manager });
	runtime.setRebindSession(bind);
	await bind(runtime.session);
	shown.length = 0;
};
const file = () => runtime.session.sessionFile;
const entries = (path) => readFileSync(path, "utf8").trim().split("\n").map((l) => JSON.parse(l));
const stays = async (why, command = "/relay") => {
	const before = file();
	const count = requests.length;
	shown.length = 0;
	await runtime.session.prompt(command);
	assert.equal(file(), before, `same session: ${why}`);
	assert.match(shown.at(-1), /^Not moved to a new session\. [\s\S]*\n새 세션으로 바꾸지 않았습니다\./);
	assert.match(shown.at(-1), why);
	return requests.length - count;
};
const core = async (path, body) => JSON.parse(await (await realFetch(`${process.env.MEMNEST_URL}${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })).text());
const stored = async (title) => (await core("/search", { query: "memnest-task-card", project: "task-cards", n_results: 50, recent_first: true })).results.find((r) => r.document.startsWith(`[memnest-task-card] ${title}\n`))?.document;

try {
	// 1. No card yet: the model writes one, the card keeps the user's words but not memnest's prompts.
	await fresh();
	assert.equal(await stays(/no conversation/), 0);
	const first = file();
	await runtime.session.setModel(faux.getModel("big"));
	runtime.session.setThinkingLevel("high");
	await runtime.session.prompt("Build the harbor importer. Never touch production.");
	onSave = (asked) => {
		assert.match(asked, /with a short title/);
		return saveCard("harbor", "BODY-ONE next: write the parser");
	};
	await runtime.session.prompt("/relay");
	assert.notEqual(file(), first, "a new session replaced the old one");
	assert.match(shown.at(-1), /only the task card "harbor" open\. To go back: \/resume, or pi --session /);
	assert.ok(shown.at(-1).includes(entries(first)[0].id), "names the old session");
	const kickoff = requests.at(-1);
	assert.match(text(kickoff.messages), /continues the work in the pinned task card[\s\S]*approves nothing[\s\S]*do not start it/);
	assert.match(getCurrentSystemPrompt(kickoff.messages), /BODY-ONE[\s\S]*Never touch production/);
	assert.doesNotMatch(JSON.stringify(kickoff.messages.filter((m) => m.role !== "system")), /Build the harbor importer/, "the old conversation is not copied");
	assert.equal(runtime.session.model.id, "big", "the model picked in the old session is kept");
	assert.equal(runtime.session.thinkingLevel, "high");
	const [header, ...rest] = entries(file());
	assert.equal(header.parentSession, first);
	assert.ok(rest.every((e) => e.timestamp >= header.timestamp), "the transcript watcher drops entries older than the header");
	assert.deepEqual(rest.filter((e) => e.type === "session_info").map((e) => e.name), ["harbor"]);
	assert.doesNotMatch(await stored("harbor"), /memnest \/relay/, "memnest's prompts are not the user's words");
	// The new session has no user message yet; its work can still be handed on.
	onSave = () => saveCard("harbor", "BODY-ONE-B");
	const relayed = file();
	await runtime.session.prompt("/relay");
	assert.notEqual(file(), relayed, "/relay works again right after a /relay");

	// 2. An open card and words after the command: exact title, the words are the first request.
	const second = file();
	onSave = (asked) => {
		assert.match(asked, /exact title \\"harbor\\"/);
		return saveCard("harbor", "BODY-TWO");
	};
	await runtime.session.prompt("parser is done");
	await runtime.session.prompt("/relay 이제 테스트부터 써 줘");
	assert.notEqual(file(), second);
	assert.match(text(requests.at(-1).messages), /이제 테스트부터 써 줘/);
	assert.match(getCurrentSystemPrompt(requests.at(-1).messages), /BODY-TWO/);
	assert.match(await stored("harbor"), /이제 테스트부터 써 줘/, "the user's own request is recorded in the card");

	// 3. Refusals before the model is asked for anything.
	subagents = 2;
	assert.equal(await stays(/2 subagent\(s\) still running/), 0);
	subagentsAnswer = false;
	assert.equal(await stays(/Could not check for running subagents/), 0);
	subagentsAnswer = true;
	subagents = 0;
	broken = () => true;
	assert.equal(await stays(/Memnest does not answer/), 0);
	broken = () => false;

	// 4. Failures during the save.
	broken = (path, init) => path === "/task-card" && JSON.parse(init.body).action === "save";
	onSave = () => saveCard("harbor", "BODY-LOST");
	await stays(/The task card was not saved/);
	broken = () => false;
	assert.match(await stored("harbor"), /BODY-TWO/);
	onSave = () => fauxAssistantMessage("I would rather not.");
	await stays(/The task card was not saved/);
	onSave = () => saveCard("another title", "x");
	await stays(/The task card was not saved/);
	onSave = () => {
		broken = (path) => path.startsWith("/chunk/");
		return saveCard("harbor", "BODY-THREE");
	};
	select = (options) => options.find((o) => o.includes("harbor"));
	await stays(/could not be read back/);
	broken = () => false;
	onSave = () => {
		subagents = 1;
		return saveCard("harbor", "BODY-FOUR");
	};
	await stays(/1 subagent\(s\) still running/);
	subagents = 0;
	onSave = () => {
		runtime.session.prompt("wait, one more thing", { streamingBehavior: "steer" });
		return saveCard("harbor", "BODY-FIVE");
	};
	await stays(/You sent another message/);

	// 5. The user's cancels: the save turn, the card choice, and another extension's switch prompt.
	onSave = async (_asked, options) => {
		setTimeout(() => runtime.session.abort(), 20);
		await new Promise((resolve) => options.signal.addEventListener("abort", resolve));
		return fauxAssistantMessage("", { stopReason: "aborted" });
	};
	await stays(/\/relay was cancelled/);
	select = () => undefined;
	assert.equal(await stays(/\/relay was cancelled/), 0);
	select = (options) => options.find((o) => o.includes("harbor"));
	onSave = () => saveCard("harbor", "BODY-SIX");
	cancelSwitch = true;
	await stays(/The switch was cancelled/);
	cancelSwitch = false;

	// 6. A running turn is waited for, a second /relay is refused, and only the chosen card is open afterwards.
	let release;
	onTurn = () => new Promise((resolve) => (release = () => resolve(fauxAssistantMessage("long work done"))));
	const work = runtime.session.prompt("long work");
	while (!release) await new Promise((resolve) => setTimeout(resolve, 5));
	const third = file();
	shown.length = 0;
	const relay = runtime.session.prompt("/relay");
	await runtime.session.prompt("/relay");
	assert.match(shown[0], /waits for the current work/);
	assert.match(shown[1], /already running/);
	assert.equal(file(), third);
	onTurn = () => undefined;
	release();
	await work;
	await relay;
	assert.notEqual(file(), third);
	assert.match(JSON.stringify(entries(third)), /long work done/, "the running turn finished in the old session");
	assert.deepEqual(entries(file()).find((e) => e.customType === "memnest-task-card" && e.data).data.titles, ["harbor"]);
	assert.doesNotMatch(getCurrentSystemPrompt(requests.at(-1).messages), /another title/);

	// 7. Esc while waiting stops the work and cancels.
	release = undefined;
	onTurn = (_last, options) => new Promise((resolve) => {
		release = true;
		options.signal.addEventListener("abort", () => resolve(fauxAssistantMessage("", { stopReason: "aborted" })));
	});
	const stopped = runtime.session.prompt("more work");
	while (!release) await new Promise((resolve) => setTimeout(resolve, 5));
	setTimeout(() => runtime.session.abort(), 20);
	assert.equal(await stays(/\/relay was cancelled/), 0);
	await stopped;
	onTurn = () => undefined;

	// 8. The old session still opens with its conversation and its card.
	assert.ok(existsSync(first));
	await runtime.switchSession(first);
	await runtime.session.prompt("back again");
	assert.match(JSON.stringify(requests.at(-1).messages), /Build the harbor importer/);
	assert.match(getCurrentSystemPrompt(requests.at(-1).messages), /BODY-SIX/);

	// 9. A session that is not saved cannot be returned to.
	await fresh(SessionManager.inMemory(dir));
	await runtime.session.prompt("hello");
	assert.equal(await stays(/not saved to a file/), 0);

	assert.deepEqual(errors, []);
	assert.equal(editor, "");
	console.log("relay SDK: new card, open card with a request, 15 refusals and cancels, waiting, return to the old session");
} finally {
	await runtime?.dispose();
	await modelRuntime.dispose();
	rmSync(dir, { recursive: true, force: true });
}
