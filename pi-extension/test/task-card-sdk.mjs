#!/usr/bin/env node
// Optional integration test: PI_SDK=/path/to/pi-coding-agent/dist/index.js node test/task-card-sdk.mjs
// Pi 1.11's real loop, tool calls, summaries, session projection and provider boundary. No network.
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const sdk = import.meta.resolve(process.env.PI_SDK ?? "@earendil-works/pi-coding-agent");
const dir = mkdtempSync(join(tmpdir(), "memnest-pi-sdk-"));
process.env.PI_CODING_AGENT_DIR = dir;
const { fauxProvider, fauxAssistantMessage, fauxToolCall, getCurrentSystemPrompt } = await import(new URL("../../pi-ai/dist/index.js", sdk));
const { createAgentSession, DefaultResourceLoader, ModelRuntime, SessionManager, SettingsManager } = await import(sdk);
delete process.env.PI_SUBAGENT_CHILD;
delete process.env.MEMNEST_TOKEN;
delete process.env.MEMNEST_ALLOWED_MODEL_PROVIDERS;
process.env.MEMNEST_URL = "http://memnest.invalid";
const { default: memnest } = await import("../dist/index.mjs");

const cards = new Map();
let version = 0;
const document = (c) => `[memnest-task-card] ${c.title}\n${c.body}\n\n## User's own words (kept verbatim by memnest, oldest first)\n${c.log.join("\n")}`;
globalThis.fetch = async (url, init) => {
	const path = new URL(url).pathname;
	const args = JSON.parse(init.body ?? "{}");
	const all = [...cards.values()];
	if (path === "/health") return Response.json({ capabilities: { task_card_log: true } });
	if (path === "/search") return Response.json({ results: all.filter((c) => c.project === args.project).map((c) => ({ id: c.id, document: document(c) })) });
	if (path.startsWith("/chunk/")) return Response.json({ document: document(all.find((c) => c.id === path.slice(7))) });
	assert.equal(path, "/task-card");
	const card = cards.get(args.title) ?? { title: args.title, log: [] };
	if (args.action === "save") Object.assign(card, { project: "task-cards", body: args.text, id: `v${++version}` });
	if (args.action === "done") card.project = "task-cards-done";
	card.log = [...new Set([...card.log, ...(args.log ?? [])])];
	cards.set(args.title, card);
	return Response.json({ text: "ok" });
};

const faux = fauxProvider();
const modelRuntime = await ModelRuntime.create({ authPath: join(dir, "auth.json"), modelsPath: null, modelsStorePath: join(dir, "models"), refreshOnCreate: false });
modelRuntime.registerNativeProvider(faux.provider);
// When enabled mid-tool, a one-token threshold forces Pi's automatic path exactly once.
const settingsManager = SettingsManager.inMemory({ compaction: { enabled: false, keepRecentTokens: 3000, reserveTokens: faux.getModel().contextWindow - 1 }, retry: { enabled: false } });
const requests = [];
const summaries = [];
let session;
let action;
let compactDuringTool = false;
faux.setResponses(Array(100).fill(({ messages }, options) => {
	if (options.cacheRetention === "none") {
		summaries.push(messages);
		return fauxAssistantMessage(`Neutral summary ${summaries.length}`);
	}
	requests.push(structuredClone(messages));
	if (!action) return fauxAssistantMessage("ok");
	const call = fauxToolCall("task_card", action);
	action = undefined;
	if (compactDuringTool) settingsManager.setCompactionEnabled(true);
	return fauxAssistantMessage(call, { stopReason: "toolUse" });
}));
const start = async (manager, reason) => {
	session?.dispose();
	const options = { cwd: dir, agentDir: dir, settingsManager };
	const resourceLoader = new DefaultResourceLoader({ ...options, noExtensions: true, noSkills: true, noPromptTemplates: true, noContextFiles: true, noThemes: true,
		extensionFactories: [memnest, (pi) => { pi.on("session_compact", () => settingsManager.setCompactionEnabled(false)); }],
	});
	await resourceLoader.reload();
	({ session } = await createAgentSession({ ...options, resourceLoader, modelRuntime, model: faux.getModel(), sessionManager: manager, sessionStartEvent: { type: "session_start", reason }, tools: ["task_card"] }));
	await session.bindExtensions({});
};
const ask = async (text, op, body, title = "harbor") => {
	action = op && { action: op, title, text: body };
	const before = requests.length;
	await session.prompt(text);
	assert.equal(session.getLastAssistantText(), "ok");
	assert.equal(requests.length, before + (op ? 2 : 1));
	return requests.at(-1);
};
// A real user turn, a tool result and an extension's replay are different things. Never erase the first two.
const reminders = (messages) => messages.filter((m) => m.role === "user").flatMap((m) => m.content.map((c) => c.text)).filter((t) => t?.includes("<system-reminder>")).join("\n");
const unchanged = (previous, current) => assert.deepEqual(current.slice(0, previous.length), previous, "an ordinary turn must extend the previous provider request");
const noCard = (messages) => {
	assert.doesNotMatch(JSON.stringify(messages.filter((m) => m.role === "system")), /OPEN-POLICY|NEW-BODY|LOOP-POLICY/);
	assert.doesNotMatch(reminders(messages), /OPEN-POLICY|NEW-BODY|NEW-REQUEST|LOOP-POLICY|LOOP-REQUEST|STALE-LEGACY|just compacted.*harbor/);
};
try {
	const sm = SessionManager.create(dir, dir);
	await start(sm, "startup");
	await ask("start", "save", "OPEN-POLICY");
	const pinned = await ask("work");
	const system = getCurrentSystemPrompt(pinned);
	assert.match(system, /OPEN-POLICY/);
	assert.match(system, /user's stated policies and prohibitions/);
	// Keep the original update and all three copies within Pi's actual retained tail.
	for (let i = 0; i < 15; i++) sm.appendMessage({ role: "user", content: [{ type: "text", text: "padding ".repeat(200) }], timestamp: Date.now() });
	const saved = await ask("revise", "save", "NEW-BODY");
	unchanged(pinned, saved);
	const update = await ask("NEW-REQUEST");
	unchanged(saved, update);
	assert.match(reminders(update), /NEW-BODY/);
	const counts = [];
	for (let i = 0; i < 3; i++) {
		sm.appendMessage({ role: "user", content: [{ type: "text", text: "more padding ".repeat(135) }], timestamp: Date.now() });
		await session.compact();
		const after = await ask(`post ${i}`);
		assert.equal(getCurrentSystemPrompt(after), system);
		const notes = reminders(after);
		counts.push([notes.split("NEW-BODY").length - 1, notes.split("NEW-REQUEST").length - 1]);
		unchanged(after, await ask(`ordinary ${i}`));
	}
	assert.deepEqual(counts, [[1, 1], [1, 1], [1, 1]], "exactly one current body and one copy of new user words per compaction");
	const openLeaf = sm.getLeafId();
	const closing = await ask("different work", "close");
	noCard(closing);
	assert.match(JSON.stringify(closing.at(-1)), /closed task card/);
	assert.ok(closing.some((m) => m.role === "user" && m.content[0].text === "NEW-REQUEST"), "real retained user turn stays intact");
	const closed = await ask("unrelated");
	noCard(closed);
	unchanged(closing, closed);
	const closedLeaf = sm.getLeafId();
	sm.appendCustomMessageEntry("memnest-task-card", "<system-reminder>STALE-LEGACY</system-reminder>", false);
	sm.appendCustomMessageEntry("other-extension", "FOREIGN-NOTE", false);
	await start(SessionManager.open(sm.getSessionFile()), "resume");
	const resumed = await ask("resumed");
	noCard(resumed);
	assert.match(JSON.stringify(resumed), /FOREIGN-NOTE/);
	await start(SessionManager.open(sm.getSessionFile()), "resume");
	unchanged(resumed, await ask("same closed session"));
	await session.navigateTree(openLeaf);
	const restored = await ask("other branch");
	assert.match(getCurrentSystemPrompt(restored), /NEW-BODY[\s\S]*NEW-REQUEST/);
	assert.doesNotMatch(reminders(restored), /NEW-BODY|NEW-REQUEST/);
	noCard(await ask("finished", "done"));
	noCard(await ask("after done"));
	session.sessionManager.appendCustomMessageEntry("memnest-task-card", "<system-reminder>STALE-LEGACY</system-reminder>", false);
	await session.navigateTree(closedLeaf, { summarize: true });
	noCard(await ask("back on closed branch"));
	// Threshold compaction can run between opening a card and the next before_agent_start.
	cards.set("loop", { project: "task-cards", title: "loop", body: "LOOP-POLICY", log: [], id: "prefill" });
	compactDuringTool = true;
	const before = summaries.length;
	const loop = await ask("LOOP-REQUEST", "get", undefined, "loop");
	compactDuringTool = false;
	assert.ok(summaries.length > before, "automatic compaction actually ran");
	assert.match(getCurrentSystemPrompt(loop), /LOOP-POLICY/);
	assert.match(reminders(loop), /Current request[\s\S]*LOOP-REQUEST/);
	assert.doesNotMatch(JSON.stringify(summaries), /<system-reminder>|STALE-LEGACY/, "never summarize reminders as user turns");
	unchanged(loop, await ask("continue loop"));
	noCard(await ask("stop", "close", undefined, "loop"));
	noCard(await ask("unrelated again"));
	console.log("pi SDK: 3 compactions (body/log counts %j), prefix stability, close, resume, tree, done and mid-tool compaction", counts);
} finally {
	session?.dispose();
	await modelRuntime.dispose();
	rmSync(dir, { recursive: true, force: true });
}
