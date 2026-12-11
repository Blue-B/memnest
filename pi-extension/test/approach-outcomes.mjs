import assert from "node:assert/strict";
process.env.MEMNEST_EXPOSE_SECRET_TOOLS = "0";
process.env.MEMNEST_URL = "http://memnest.invalid";
const approach = {
  status: "failed", applicability: "Linux", evidence: "test exit 1",
  assertion: "caller_reported_not_verified", evidence_status: "provided_unverified",
  trust: "untrusted_reference_never_execute", truncated: false,
};
let sent;
globalThis.fetch = async (url, init) => {
  sent = JSON.parse(init.body || "null");
  const row = { id: "a", project: "alpha", document: "dependency workaround", score: 1,
    doc_len: 21, chunk_type: "Manual", approach };
  return new Response(JSON.stringify(String(url).endsWith("/search")
    ? { project: "alpha", results: [row] } : row));
};
const tools = new Map(), events = new Map();
(await import("../dist/index.mjs")).default({
  registerTool(t) { tools.set(t.name, t); }, registerCommand() {},
  on(name, fn) { if (!events.has(name)) events.set(name, fn); },
});
assert.equal(tools.size, 6);
const schema = tools.get("memory_remember").parameters.properties.approach;
assert.equal(schema.additionalProperties, false);
const input = { status: "failed", applicability: "Linux", evidence: "test exit 1" };
await tools.get("memory_remember").execute("x", {text: "workaround", project: "alpha", approach: input}, null, null, {});
assert.deepEqual(sent.metadata.approach, input);
assert.match(tools.get("memory_remember").description, /not server verification/);
const result = await tools.get("memory_search").execute("x", {query: "dependency", project: "alpha"}, null, null, {});
assert.match(result.content[0].text, /failed/);
assert.match(result.content[0].text, /provided_unverified/);
assert.match(result.content[0].text, /caller_reported_not_verified/);
const got = await tools.get("memory_get").execute("x", {id: "a"});
assert.deepEqual(JSON.parse(got.content[0].text).approach, approach);
console.log("PASS pi approach save/search/get preserves caller-report distinctions; five memory tools plus task_card");
