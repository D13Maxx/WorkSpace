// Adding up what model replies used, and saying it. Types only from ./api, so the tests can load it.
import type { UsageLine } from "./api";

export interface Totals {
  input: number;
  cached: number;
  /** What the model wrote, its reasoning included. */
  output: number;
  reasoning: number;
  /** US dollars, only as the providers reported it; null when none did. */
  cost: number | null;
  /** Tokens that came without a price. */
  unpriced: number;
}

export function total(lines: UsageLine[]): Totals {
  const t: Totals = { input: 0, cached: 0, output: 0, reasoning: 0, cost: null, unpriced: 0 };
  for (const l of lines) {
    t.input += l.input_tokens;
    t.cached += l.cached_tokens;
    t.output += l.output_tokens;
    t.reasoning += l.reasoning_tokens;
    t.unpriced += l.unpriced_tokens;
    if (l.cost !== null) t.cost = (t.cost ?? 0) + l.cost;
  }
  return t;
}

/** 950, 12.3k, 1.2M. */
export function tokens(n: number): string {
  if (n < 1000) return String(n);
  // 999,950 and up would round to "1000k".
  const [by, unit] = n < 999_950 ? [1000, "k"] : [1_000_000, "M"];
  return `${(n / by).toFixed(1).replace(/\.0$/, "")}${unit}`;
}

/** Cents, or a tenth of one for small sums; never "$0.00" for something that cost money. */
export function money(n: number): string {
  if (n > 0 && n < 0.001) return "<$0.001";
  return `$${n.toFixed(n > 0 && n < 0.1 ? 3 : 2)}`;
}

/** The tokens by kind: what went in, the answer, and the reasoning apart from it. */
export function kinds(t: Totals): string {
  const parts = [`${tokens(t.input)} in`, `${tokens(t.output - t.reasoning)} out`];
  if (t.reasoning) parts.push(`${tokens(t.reasoning)} reasoning`);
  return parts.join(" · ");
}

/** "78% cached": how much of the input was read from a cache; "" for none. */
export const cachedShare = (t: Totals) => (t.cached ? `${Math.round((t.cached / t.input) * 100)}% cached` : "");

/** In one line: the cost where the provider says it, else the tokens by kind. */
export function inShort(t: Totals): string {
  if (t.cost === null) return kinds(t);
  return [money(t.cost), t.unpriced ? `${tokens(t.unpriced)} more tokens without a price` : `${tokens(t.input + t.output)} tokens`].join(" · ");
}

/** The lines under each key, dearest first, then by tokens. */
export function groupUsage(lines: UsageLine[], key: (l: UsageLine) => string): { key: string; lines: UsageLine[]; total: Totals }[] {
  const groups = new Map<string, UsageLine[]>();
  for (const l of lines) groups.set(key(l), [...(groups.get(key(l)) ?? []), l]);
  return [...groups]
    .map(([k, ls]) => ({ key: k, lines: ls, total: total(ls) }))
    .sort((a, b) => (b.total.cost ?? 0) - (a.total.cost ?? 0) || b.total.input + b.total.output - a.total.input - a.total.output);
}
