// Checks how usage is added up and worded: `node scripts/test-usage.mjs`.
import assert from "node:assert/strict";

const { cachedShare, groupUsage, inShort, kinds, money, tokens, total } = await import("../src/usage.ts");

assert.deepEqual([0, 950, 12_340, 20_000, 999_949, 999_950, 1_234_567].map(tokens), ["0", "950", "12.3k", "20k", "999.9k", "1M", "1.2M"]);
assert.deepEqual([0, 0.0004, 0.0042, 0.42, 12.5].map(money), ["$0.00", "<$0.001", "$0.004", "$0.42", "$12.50"]);

const line = (worker, model_id, cost, extra = {}) => ({
  conversation: "c1", title: "Shop", worker, dispatch: worker && "d1", backend: "openrouter", model_id,
  input_tokens: 100_000, cached_tokens: 75_000, output_tokens: 5_000, reasoning_tokens: 2_000,
  cost, unpriced_tokens: cost === null ? 105_000 : 0, ...extra,
});

// Priced: the cost and all the tokens.
const priced = total([line("", "lead", 0.4), line("tester", "cheap", 0.02)]);
assert.equal(inShort(priced), "$0.42 · 210k tokens");
assert.equal(cachedShare(priced), "75% cached");

// No price from the provider: tokens by kind, and never a zero cost.
const unpriced = total([line("", "claude", null)]);
assert.equal(unpriced.cost, null);
assert.equal(inShort(unpriced), "100k in · 3k out · 2k reasoning");
assert.equal(kinds(total([line("", "plain", null, { reasoning_tokens: 0 })])), "100k in · 5k out");

// Some priced, some not: both are said. Free is a price.
assert.equal(inShort(total([line("", "a", 0.4), line("", "b", null)])), "$0.40 · 105k more tokens without a price");
assert.equal(inShort(total([line("", "free", 0)])), "$0.00 · 105k tokens");
assert.equal(cachedShare(total([line("", "a", 1, { cached_tokens: 0 })])), "");

// Dearest first.
const groups = groupUsage([line("", "a", 0.1), line("t", "b", 0.3), line("r", "a", 0.1), line("", "c", null)], (l) => l.model_id);
assert.deepEqual(groups.map((g) => g.key), ["b", "a", "c"]);
assert.equal(groups[1].total.input, 200_000);
console.log("usage: ok");
