// Checks which picked models are flagged as gone: `node scripts/test-models.mjs`.
import assert from "node:assert/strict";

const { gone, goneFromTeam } = await import("../src/models.ts");

const option = (backend, model_id, listed = true) => ({ backend, model_id, display_name: model_id, unprofiled: false, listed, tools: true, team: true });
const pick = (model_id, backend = "openrouter") => ({ backend, model_id });
const models = [option("openrouter", "qwen4"), option("openrouter", "kimi"), option("groq", "llama", false)];

assert.equal(gone(models, pick("qwen4")), false, "on the list");
assert.equal(gone(models, pick("qwen4:batch")), true, "its provider no longer offers it");
assert.equal(gone(models, pick("other", "groq")), false, "that provider gave no list, so nothing is known");
assert.equal(gone(models, pick("claude", "anthropic")), false, "nor did that one");
assert.equal(gone([], pick("qwen4")), false, "nothing loaded yet");

const roles = [
  { role: "tester", description: "", model: pick("qwen4:batch"), fallbacks: [pick("kimi"), pick("codestral")] },
  { role: "reviewer", description: "", model: null, fallbacks: [] },
];
assert.deepEqual(goneFromTeam(models, pick("old"), [pick("kimi"), pick("older")], roles), [
  "every worker: old",
  "shared fallback: older",
  "tester: qwen4:batch",
  "tester fallback: codestral",
]);
assert.deepEqual(goneFromTeam(models, null, [], []), []);
console.log("models: ok");
