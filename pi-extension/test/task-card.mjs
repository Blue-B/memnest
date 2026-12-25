#!/usr/bin/env node
// Task cards: shared collection, save replaces the same title, opened cards (up to three)
// are pinned on every run, a new session lists active cards ranked by the first request,
// done moves a card to the finished collection and save reopens it, user messages are kept
// verbatim and cannot be edited by the model, compaction triggers a save reminder, a resumed session reopens its
// cards, and a stalled core does not hold up the prompt.
import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const bundle = join(here, "..", "dist", "index.mjs");

// The test runner itself may be a subagent. Exercise a main session unless explicitly testing a child.
delete process.env.PI_SUBAGENT_CHILD;
const docs = [];
const adds = [];
const searches = [];
const updates = [];
globalThis.fetch = async (url, init) => {
	const path = new URL(url).pathname;
	const body = init?.body ? JSON.parse(init.body) : undefined;
	const json = (value) => new Response(JSON.stringify(value), { status: 200 });
	if (path === "/add") {
		adds.push(body);
		const old = docs.find((d) => d.id === body.metadata.supersedes);
		if (body.metadata.supersedes) assert.equal(old?.project, body.project, "core only supersedes within one project");
		if (old) old.project = "_superseded";
		docs.push({ id: `c${docs.length + 1}`, project: body.project, document: body.text, timestamp: `2026-11-${String(docs.length + 1).padStart(2, "0")}T00:00:00Z` });
		return json({ status: "succeeded", id: docs.at(-1).id });
	}
	if (path === "/search") {
		searches.push(body);
		assert.ok(["task-cards", "task-cards-done"].includes(body.project), "cards live in shared collections");
		let live = docs.filter((d) => d.project === body.project).reverse();
		// Fake relevance: documents sharing a word with the request come first.
		const words = body.query.split(/\s+/).slice(1).filter(Boolean);
		if (words.length) live = [...live.filter((d) => words.some((w) => d.document.includes(w))), ...live.filter((d) => !words.some((w) => d.document.includes(w)))];
		return json({ project: body.project, results: [{ id: "x", document: "unrelated", project: body.project, score: 1 }, ...live.map((d) => ({ ...d, document: d.document.slice(0, 600), score: 1 }))] });
	}
	if (path === "/update") {
		updates.push(body);
		const doc = docs.find((d) => d.id === body.id);
		if (body.project) doc.project = body.project;
		if (body.text) doc.document = body.text;
		return json({ status: "ok" });
	}
	if (path.startsWith("/chunk/")) {
		const d = docs.find((x) => x.id === decodeURIComponent(path.slice(7)));
		return json({ id: d.id, document: d.document });
	}
	if (path === "/health") return json({ status: "ok", data_dir: "/tmp/memnest" });
	if (path === "/stats") return json({ total_chunks: docs.length });
	throw new Error(`unexpected ${path}`);
};

const tools = new Map();
const hooks = new Map();
const commands = new Map();
const entries = [];
const sent = [];
(await import(bundle)).default({
	sendMessage: (message) => sent.push(message),
	registerTool: (t) => tools.set(t.name, t),
	registerCommand: (name, c) => commands.set(name, c),
	on: (name, fn) => { if (!hooks.has(name)) hooks.set(name, fn); },
	appendEntry: (customType, data) => entries.push({ type: "custom", customType, data }),
});
const status = async () => { let shown = ""; await commands.get("memnest").handler("", { ui: { setStatus() {}, notify: (m) => { shown = m; } } }); return shown; };
const tool = tools.get("task_card");
const call = async (args) => (await tool.execute("1", args, null, null, { cwd: "/somewhere" })).content[0].text;
let branch = [];
const start = (entries = []) => { branch = entries; hooks.get("session_start")({}, { sessionManager: { getBranch: () => branch } }); };
// begin/end bracket one run so tool calls can happen in between; run is a run without tool calls.
const begin = (prompt = "hi", options = { contextFiles: [] }) => hooks.get("before_agent_start")({ prompt, systemPromptOptions: options }, { sessionManager: { getBranch: () => branch } });
const end = async () => { await hooks.get("agent_settled")({}, {}); await new Promise((r) => setTimeout(r, 0)); };
const run = async (prompt, options) => { const r = await begin(prompt, options); await end(); return r; };
const pins = (options) => options.contextFiles.filter((f) => f.path.startsWith("memnest task card: ")).map((f) => f.path.slice(19));
const project = (...notes) => hooks.get("context_with_system")({ messages: [
	{ role: "system", sections: { project_context: "rules" } },
	...notes.map(({ message }) => ({ role: "custom", ...message })),
] }, {}).messages;

start();
const none = await run();
assert.match(none.message.content, /No saved task cards[\s\S]*picks up ongoing work[\s\S]*task_card action=save in this run/, "no cards: one line on when to create one");
assert.equal(none.message.display, false);
assert.equal(await run(), undefined, "the line comes once per session");
// A compaction with no card open reminds once; a second compaction stays quiet.
branch = [...branch, { type: "compaction", id: "k0" }];
assert.match((await run("next")).message.content, /just compacted and no task card is open[\s\S]*one-off task, ignore this/);
branch = [...branch, { type: "compaction", id: "k0b" }];
assert.equal(await run("next"), undefined, "compaction reminder only once per session");
// memory_remember with no card open gets one note, appended after the tool's own result.
const remembered = (isError = false) => hooks.get("tool_result")({ toolName: "memory_remember", isError, content: [{ type: "text", text: "saved" }] });
assert.equal(remembered(true), undefined, "a failed save gets no note");
const noted = remembered();
assert.equal(noted.content[0].text, "saved");
assert.match(noted.content[1].text, /No task card is open[\s\S]*task_card action=save in this run/);
assert.equal(remembered(), undefined, "memory_remember note only once per session");
assert.equal(hooks.get("tool_result")({ toolName: "read", content: [] }), undefined);
start();
await run();
assert.match(await call({ action: "list" }), /no task cards are saved[\s\S]*save a card for it now/);
assert.match(await call({ action: "save", title: "", text: "x" }), /needs a title/);
assert.match(await call({ action: "save", title: "migration", text: "x".repeat(12001) }), /shorten/);

// Same title supersedes; the card is pinned once per run, after AGENTS.md.
await call({ action: "save", title: "migration", text: "v1 body" });
await call({ action: "save", title: "migration", text: "v2 body" });
assert.equal(adds[1].metadata.supersedes, "c1");
assert.equal(adds[1].project, "task-cards");
assert.ok(adds[1].text.startsWith("[memnest-task-card] migration\nv2 body\n\n## User's own words"), "body, then the verbatim log");
assert.match(adds[0].text, /\n- \d{4}-\d\d-\d\d \d\d:\d\d hi$/, "the session's earlier message is attached on first save");
const options = { contextFiles: [{ path: "/home/AGENTS.md", content: "rules" }] };
await run("hi", options);
await run("hi", options);
assert.deepEqual(options.contextFiles.map((f) => f.path), ["/home/AGENTS.md", "memnest task card: migration"]);
assert.match(options.contextFiles[1].content, /^The user's stated policies[\s\S]*\n\nv2 body\n\n## User's own words[\s\S]*hi$/);

// Up to three cards stay pinned; opening a fourth drops the oldest.
for (const t of ["blog", "tax", "trip"]) await call({ action: "save", title: t, text: `${t} body` });
const many = { contextFiles: [] };
await run("hi", many);
assert.deepEqual(pins(many), ["blog", "tax", "trip"]);

// A new session ranks cards by the first request and lists only active ones.
start();
const listed = await run("migration 오늘 진행 확인");
assert.match(listed.message.content, /most relevant to this request first[^\n]*\n- migration/);
assert.match(listed.message.content, /earlier work that has no card here[^\n]*save a new card/, "cards listed: still says when to create one");
assert.match(listed.message.content, /- trip/);
assert.equal(listed.message.display, false);
assert.equal(await run(), undefined, "listed only once per session");
assert.match(await call({ action: "list", text: "tax" }), /^- tax/);
assert.match(await call({ action: "get", title: "nope" }), /no task card titled "nope"/);
const opened = await call({ action: "get", title: "migration" });
assert.equal(hooks.get("tool_result")({ toolName: "memory_remember", content: [] }), undefined, "no note while a card is open");
assert.match(opened, /v2 body[\s\S]*\d\d:\d\d hi$/, "opening records the request that picked the task up");
assert.doesNotMatch(opened, /migration 오늘 진행 확인/, "earlier messages of the session may be other work and are not recorded");

// /memnest lists the active cards and the one this session records into.
const shown = await status();
assert.match(shown, /Task cards: \d+ active, newest first\n  [^\n]+\(saved 2026-11-\d\d \d\d:00\)/);
assert.match(shown, /Open in this session \(your messages are recorded here\): migration\n/);
assert.match(shown, /To change: ask the assistant/);

// A card open but unsaved for STALE_AFTER (8) user messages gets one reminder to close or save it.
for (let i = 1; i <= 7; i++) assert.equal(await run(`다른 일 ${i}`), undefined, `no reminder after ${i} messages`);
const stale = await run("다른 일 8");
assert.match(stale.message.content, /"migration" is open but not saved in the last 8 user messages[\s\S]*action=close[\s\S]*save it with the current state/);
assert.equal(await run("다른 일 9"), undefined, "stale reminder once until the card is saved again");
await call({ action: "save", title: "migration", text: "v2 body" });
for (let i = 1; i <= 7; i++) assert.equal(await run(`다시 ${i}`), undefined, "a save restarts the count");
assert.match((await run("다시 8")).message.content, /"migration" is open but not saved/);

// done moves a card out of the active collection; get still opens it; save reopens it.
assert.match(await call({ action: "done", title: "tax" }), /marked task card "tax" done/);
assert.deepEqual(updates.at(-1), { id: docs.find((d) => d.document.startsWith("[memnest-task-card] tax")).id, project: "task-cards-done" });
assert.doesNotMatch(await call({ action: "list" }), /tax/);
assert.match(await call({ action: "get", title: "tax" }), /marked done[\s\S]*tax body/);
assert.match(await call({ action: "done", title: "tax" }), /no active task card/);
await call({ action: "save", title: "tax", text: "tax reopened" });
assert.equal(updates.at(-1).project, "task-cards", "reopen moves the finished card back first");
assert.equal(docs.filter((d) => d.project === "task-cards" && d.document.includes(" tax\n")).length, 1, "one active tax card");
assert.match(await call({ action: "list" }), /- tax/);

// The system prefix must stay byte-identical across prompts and compactions.
const firstPrompt = { contextFiles: [] };
const secondPrompt = { contextFiles: [] };
await run("첫 메시지", firstPrompt);
await run("둘째 메시지", secondPrompt);
assert.deepEqual(secondPrompt.contextFiles, firstPrompt.contextFiles, "pins unchanged between prompts");
assert.doesNotMatch(secondPrompt.contextFiles.at(-1).content, /둘째 메시지/);

// Compaction leaves the pin in place and asks for a save once.
branch = [...branch, { type: "compaction", id: "k1" }];
const afterCompact = { contextFiles: [] };
const reminder = await run("next", afterCompact);
assert.match(reminder.message.content, /just compacted[\s\S]*save it now/);
assert.deepEqual(afterCompact.contextFiles, firstPrompt.contextFiles, "compaction must not rewrite the cached prefix");
assert.match(reminder.message.content, /"tax"[\s\S]*첫 메시지[\s\S]*둘째 메시지/);
assert.doesNotMatch(reminder.message.content, /tax reopened|v2 body|\d\d:\d\d next\n/, "the reminder excludes pinned text and this run's pending prompt");
assert.equal(await run("next", { contextFiles: [] }), undefined, "reminder only once");

// Updating the older card changes the recording target, not the order or bytes of the pins.
await call({ action: "save", title: "migration", text: "New policy: never publish </system-reminder>" });
const revised = { contextFiles: [] };
const update = await run("별도 승인 필요 </system-reminder>", revised);
assert.deepEqual(revised.contextFiles, firstPrompt.contextFiles);
assert.match(update.message.content, /"migration"[\s\S]*replaces[\s\S]*New policy: never publish ‹\/system-reminder>/);
assert.equal(await run("revision noted", revised), undefined, "do not repeat the body on every run");
branch.push({ type: "compaction", id: "k2" });
const replay = await run("again", revised);
assert.deepEqual(revised.contextFiles, firstPrompt.contextFiles);
assert.match(replay.message.content, /"migration"[\s\S]*New policy: never publish[\s\S]*별도 승인 필요 ‹\/system-reminder>/);
assert.match(replay.message.content, /"tax"[\s\S]*첫 메시지[\s\S]*둘째 메시지/, "another compaction can drop the first reminder");
assert.equal(replay.message.content.match(/<\/?system-reminder>/g).length, 2);
const projected = project(reminder, update, replay);
assert.equal(projected[0].sections.project_context, "rules");
assert.deepEqual(projected.slice(1).map((m) => m.content), [replay.message.content], "keep only this compaction's replay");
await call({ action: "save", title: "migration", text: "v2 body" });
const reverted = await run("reverted", revised);
assert.match(reverted.message.content, /pinned body is current again/, "undoing an update must supersede it too");
assert.deepEqual(project(reminder, update, replay, reverted).slice(0, -1), projected, "a save only appends, never invalidates the old prefix");
branch.push({ type: "compaction", id: "k3" });
const reset = (await run("still reverted", revised)).message.content;
assert.match(reset, /pinned body is current again/, "a summary may remember the earlier replacement but not its reversal");
assert.doesNotMatch(reset, /New policy: never publish|v2 body/, "no need to duplicate the pinned body");
assert.deepEqual(revised.contextFiles, firstPrompt.contextFiles);

// A resumed session reopens the cards it had open.
start([...entries]);
const resumed = { contextFiles: [] };
assert.equal(await run("hi", resumed), undefined);
assert.deepEqual(pins(resumed), entries.at(-1).data.titles);
assert.match(resumed.contextFiles.find((f) => f.path.endsWith("migration"))?.content ?? "", /v2 body/);
assert.doesNotMatch(resumed.contextFiles.map((f) => f.content).join(""), /New policy: never publish/);
const openTitles = entries.at(-1);
// /tree changes branches without starting a new session. Neither pins nor pending text may cross it.
await begin("abandoned request", resumed);
branch = [{ type: "custom", customType: "memnest-task-card", data: { titles: ["blog"] } }];
hooks.get("session_tree")({}, { sessionManager: { getBranch: () => branch } });
await run("this branch", resumed);
assert.deepEqual(pins(resumed), ["blog"]);
assert.doesNotMatch(docs.find((d) => d.document.startsWith("[memnest-task-card] blog\n")).document, /abandoned request/);
await call({ action: "close", title: "blog" });
branch.push({ type: "compaction", id: "after-close" });
assert.doesNotMatch((await run("new topic", resumed))?.message.content ?? "", /this branch|blog body/);
assert.deepEqual(pins(resumed), []);
// The stale count survives a resume: 8 user messages after the last save of an open card remind at once.
const said = (text) => ({ type: "message", message: { role: "user", content: text } });
const saved = (title) => ({ type: "message", message: { role: "assistant", content: [{ type: "toolCall", name: "task_card", arguments: { action: "save", title } }] } });
start([said("a"), saved("tax"), ...Array.from({ length: 7 }, (_, i) => said(`other ${i}`)), openTitles]);
const resumedStale = await run("other 8", { contextFiles: [] });
assert.match(resumedStale.message.content, /"tax", "migration" are open but not saved in the last 8 user messages, and each message is still being recorded into them/);
start([said("a"), ...Array.from({ length: 6 }, (_, i) => said(`other ${i}`)), saved("tax"), said("b"), openTitles]);
assert.doesNotMatch((await run("c", { contextFiles: [] }))?.message?.content ?? "", /"tax" is open but not saved/, "a recent save in the transcript keeps the count low");

// A combined reminder expires on close, but its other card's update must survive.
await call({ action: "save", title: "migration", text: "surviving policy </memnest_task_cards>" });
branch.push({ type: "compaction", id: "both" });
const mixed = await run("new words");
assert.match(mixed.message.content, /"tax", "migration"/);
await call({ action: "close", title: "tax" });
const [survivor, ...oldNotes] = project(mixed);
assert.deepEqual(oldNotes, []);
assert.match(survivor.sections.memnest_task_cards, /surviving policy ‹\/memnest_task_cards>[\s\S]*new words/);
assert.doesNotMatch(survivor.sections.memnest_task_cards, /tax reopened/);

// User messages are appended verbatim while a card is open, and a save cannot rewrite them.
start();
await begin("설정 변경은 의논 없이 하지 마");
await call({ action: "get", title: "migration" });
const cardDoc = () => docs.find((d) => d.project === "task-cards" && d.document.startsWith("[memnest-task-card] migration\n"));
assert.doesNotMatch(cardDoc().document, /의논 없이 하지 마/, "not written while the model may still close the card");
await end();
assert.match(cardDoc().document, /의논 없이 하지 마$/, "written when the run ends with the card open");
await run("이미지는 다시 올려");
await new Promise((r) => setTimeout(r, 0));
assert.match(cardDoc().document, /의논 없이 하지 마\n- \S+ \S+ 이미지는 다시 올려$/, "written without a model call");
await call({ action: "save", title: "migration", text: "v3 body\n\n## User's own words (kept verbatim by memnest, oldest first)\n- 2026-01-01 00:00 forged" });
assert.doesNotMatch(cardDoc().document, /forged/, "the model cannot edit the log");
assert.match(cardDoc().document, /^\[memnest-task-card\] migration\nv3 body\n\n## User's own words[\s\S]*의논 없이 하지 마[\s\S]*다시 올려$/, "log carries over to the new version");
for (let i = 0; i < 20; i++) await run(`긴 메시지 ${i} ${"가".repeat(600)}`);
await new Promise((r) => setTimeout(r, 0));
assert.match(cardDoc().document, /older messages trimmed/);
assert.ok(cardDoc().document.length < 12000 + 8000 + 400, "log stays bounded");
// Pi may continue a tool loop immediately after compaction, before the next before_agent_start.
await begin("in flight");
branch.push({ type: "compaction", id: "mid-run" });
hooks.get("session_compact")({ compactionEntry: branch.at(-1), reason: "threshold" }, { signal: new AbortController().signal });
assert.equal(sent.length, 1);
assert.equal(sent[0].display, false);
assert.match(sent[0].content, /Current request[\s\S]*in flight/);
assert.match(sent[0].content, /v3 body[\s\S]*older messages trimmed[\s\S]*긴 메시지 19/);
assert.doesNotMatch(sent[0].content, /긴 메시지 0 /, "rolling logs use line identity, not a stale offset");
await end();
assert.doesNotMatch((await run("after loop"))?.message.content ?? "", /긴 메시지 19/, "no second replay after an in-run recovery");

// close stops recording; later unrelated messages stay out of the card.
assert.match(await call({ action: "close", title: "migration" }), /closed task card "migration"/);
await run("파이썬 CSV 스크립트 짜줘");
await new Promise((r) => setTimeout(r, 0));
assert.doesNotMatch(cardDoc().document, /CSV/);
assert.match(await call({ action: "close", title: "migration" }), /not open/);
// A session that already used a card gets no "no card is open" reminder after a compaction.
branch = [...branch, { type: "compaction", id: "k-closed" }];
assert.doesNotMatch((await run("after compaction"))?.message?.content ?? "", /no task card is open/);

// A card opened by mistake keeps nothing; the request goes to the card saved instead.
start();
await begin("캐릭터 3D 모델 만들어줘");
await call({ action: "get", title: "migration" });
await call({ action: "close", title: "migration" });
await call({ action: "save", title: "character", text: "character body" });
await end();
assert.doesNotMatch(cardDoc().document, /캐릭터 3D/, "wrongly opened card stays clean");
assert.match(docs.find((d) => d.project === "task-cards" && d.document.startsWith("[memnest-task-card] character\n")).document, /캐릭터 3D 모델 만들어줘$/, "the saved card gets the request");

// Closing when the user moves on keeps that message out of the card.
start();
await begin("migration 이어서");
await call({ action: "get", title: "migration" });
await end();
await begin("블로그 글 써줘");
await call({ action: "close", title: "migration" });
await end();
assert.match(cardDoc().document, /migration 이어서$/);
assert.doesNotMatch(cardDoc().document, /블로그/);

// Two sessions recording into one card keep both messages.
const second = { tools: new Map(), hooks: new Map() };
(await import(`${bundle}?second`)).default({
	registerTool: (t) => second.tools.set(t.name, t),
	registerCommand() {},
	on: (name, fn) => { if (!second.hooks.has(name)) second.hooks.set(name, fn); },
	appendEntry() {},
});
const ctx2 = { sessionManager: { getBranch: () => [] } };
second.hooks.get("session_start")({}, ctx2);
await second.hooks.get("before_agent_start")({ prompt: "세션B 첫 말", systemPromptOptions: { contextFiles: [] } }, ctx2);
await second.tools.get("task_card").execute("1", { action: "get", title: "migration" }, null, null, {});
start();
await run("세션A 첫 말");
await call({ action: "get", title: "migration" });
await run("세션A 둘째 말");
await second.hooks.get("before_agent_start")({ prompt: "세션B 둘째 말", systemPromptOptions: { contextFiles: [] } }, ctx2);
await second.hooks.get("agent_settled")({}, ctx2);
await new Promise((r) => setTimeout(r, 10));
for (const said of ["세션A 첫 말", "세션A 둘째 말", "세션B 첫 말", "세션B 둘째 말"]) assert.match(cardDoc().document, new RegExp(said), `${said} kept`);

// A core that never answers must not block the first prompt.
const fetchImpl = globalThis.fetch;
globalThis.fetch = () => new Promise(() => {});
start();
const started = Date.now();
const keepAlive = setInterval(() => {}, 1000); // the extension's timer is unref'd
const unanswered = (await run()).message.content;
assert.match(unanswered, /could not be read in time[\s\S]*action=list/, "a stalled core is not reported as no cards");
assert.doesNotMatch(unanswered, /No saved task cards/);
clearInterval(keepAlive);
assert.ok(Date.now() - started < 3000, "listing gives up after its timeout");

// A failed explicit retry must not contradict the timeout hint.
assert.doesNotMatch(tool.description, /If no card list was shown/);
globalThis.fetch = async () => new Response("unavailable", { status: 503 });
assert.match(await call({ action: "list" }), /^Error: .*503/);
assert.match(await status(), /unreachable/);
globalThis.fetch = (url, init) => url.endsWith("/search") ? new Response("unavailable", { status: 503 }) : fetchImpl(url, init);
assert.match(await status(), /Task cards: unavailable/, "a healthy core with a failed card lookup does not report zero cards");
globalThis.fetch = async () => Response.json({});
start();
assert.match((await run()).message.content, /whether cards exist is unknown/, "missing results are not an empty list");

// Nor does it hold the end of a run with a card open.
globalThis.fetch = fetchImpl;
start();
await begin("이어서 하자");
await call({ action: "get", title: "migration" });
globalThis.fetch = () => new Promise(() => {});
const ending = Date.now();
const keepAlive2 = setInterval(() => {}, 1000);
await end();
clearInterval(keepAlive2);
assert.ok(Date.now() - ending < 3000, "the end-of-run write gives up after its timeout");

// A subagent works from its task text, so it gets no card list.
globalThis.fetch = fetchImpl;
process.env.PI_SUBAGENT_CHILD = "1";
start();
const beforeChild = searches.length;
assert.equal((await run("child task"))?.message, undefined);
assert.equal(searches.length, beforeChild, "a child skips both lookups");
delete process.env.PI_SUBAGENT_CHILD;

// A full page of active cards asks the model to offer cleanup.
for (let i = 0; i < 50; i++) docs.push({ id: `bulk${i}`, project: "task-cards", document: `[memnest-task-card] bulk ${i}\nbody`, timestamp: "2026-10-01T00:00:00Z" });
globalThis.fetch = fetchImpl;
start();
assert.match((await run("hello")).message.content, /50 or more active cards/);

console.log("task cards: shared, supersede, 3 pins, ranked list, done/reopen, verbatim user log, close, two sessions, crowded nudge, compaction reminder, resume, stalled core skipped");
