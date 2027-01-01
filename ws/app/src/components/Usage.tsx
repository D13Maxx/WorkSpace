import { useEffect, useState } from "react";
import { villain } from "../agents";
import { api, type ModelOption, type UsageLine } from "../api";
import { cachedShare, groupUsage, inShort, kinds, money, tokens, total, type Totals } from "../usage";

/** A chat's cost and tokens under its title; opens to who spent what. */
export function ChatUsage({ lines, modelNames }: { lines: UsageLine[]; modelNames: Map<string, string> }) {
  if (!lines.length) return null;
  const all = total(lines);
  const team = lines.some((l) => l.worker);
  const rows = groupUsage(lines, (l) => `${l.worker}\n${l.backend}/${l.model_id}`);
  return (
    <details className="chat-usage">
      <summary title="What this chat has used. Costs are what the provider reported, never an estimate.">
        {[inShort(all), cachedShare(all)].filter(Boolean).join(" · ")}
      </summary>
      <ul>
        {rows.map((r) => (
          <li key={r.key}>
            <span className="usage-who">
              <strong>{r.lines[0].worker ? villain(r.lines[0].worker) : team ? villain("lead") : "This chat"}</strong>{" "}
              <span className="muted">{modelNames.get(r.lines[0].model_id) ?? r.lines[0].model_id}</span>
            </span>
            <span className="usage-cost">{r.total.cost === null ? "" : money(r.total.cost)}</span>
            <span className="muted usage-kinds">{[kinds(r.total), cachedShare(r.total)].filter(Boolean).join(" · ")}</span>
          </li>
        ))}
      </ul>
    </details>
  );
}

const RANGES = [
  { label: "Today", days: 0 },
  { label: "7 days", days: 6 },
  { label: "30 days", days: 29 },
];

/** Midnight here, `days` days ago, in unix seconds. */
function since(days: number): number {
  const d = new Date();
  d.setHours(0, 0, 0, 0);
  d.setDate(d.getDate() - days);
  return Math.floor(d.getTime() / 1000);
}

function Table({ what, rows }: { what: string; rows: { key: string; name: string; total: Totals }[] }) {
  return (
    <table className="usage-table">
      <thead>
        <tr>
          <th scope="col">{what}</th>
          <th scope="col">Cost</th>
          <th scope="col">Input</th>
          <th scope="col">Cached</th>
          <th scope="col">Output</th>
          <th scope="col">Reasoning</th>
        </tr>
      </thead>
      <tbody>
        {rows.map(({ key, name, total: t }) => (
          <tr key={key}>
            <th scope="row" title={name}>
              {name}
            </th>
            <td title={t.unpriced ? `${tokens(t.unpriced)} tokens came without a price` : undefined}>
              {t.cost === null ? <span className="muted">not given</span> : `${money(t.cost)}${t.unpriced ? "+" : ""}`}
            </td>
            <td>{tokens(t.input)}</td>
            <td>{t.cached ? `${Math.round((t.cached / t.input) * 100)}%` : ""}</td>
            <td>{tokens(t.output - t.reasoning)}</td>
            <td>{t.reasoning ? tokens(t.reasoning) : ""}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** Settings: everything spent, by model and by chat. */
export function UsageSection({ models }: { models: ModelOption[] }) {
  const [days, setDays] = useState(0);
  const [lines, setLines] = useState<UsageLine[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    api.usageSince(since(days)).then(
      (l) => {
        if (!current) return;
        setLines(l);
        setError(null);
      },
      (e) => current && setError(String(e)),
    );
    return () => {
      current = false;
    };
  }, [days]);

  const nameOf = (l: UsageLine) => models.find((m) => m.backend === l.backend && m.model_id === l.model_id)?.display_name ?? l.model_id;
  const chatOf = (l: UsageLine) => (l.conversation === null ? "Workshop, outside any chat" : (l.title ?? "A deleted chat"));
  const all = total(lines ?? []);
  return (
    <section>
      <h3>Usage</h3>
      <p className="muted">
        What your models used, workers included. A cost is what the provider charged for the reply, in US dollars; OpenRouter reports
        it. Where a provider does not, only the tokens show. Counted from when this was added, and a reply you stop may be missing.
      </p>
      <div className="row usage-range" role="group" aria-label="Period">
        {RANGES.map((r) => (
          <button key={r.days} className={days === r.days ? "selected" : ""} aria-pressed={days === r.days} onClick={() => setDays(r.days)}>
            {r.label}
          </button>
        ))}
      </div>
      {error && <p className="failure">{error}</p>}
      {lines && !lines.length && <p className="muted">Nothing used in this time.</p>}
      {lines && lines.length > 0 && (
        <>
          <p className="usage-total">
            <strong>{all.cost === null ? `${tokens(all.input + all.output)} tokens` : money(all.cost)}</strong>{" "}
            <span className="muted">{[kinds(all), cachedShare(all)].filter(Boolean).join(" · ")}</span>
          </p>
          {all.cost !== null && all.unpriced > 0 && <p className="muted">{tokens(all.unpriced)} of those tokens came without a price, so they are not in the cost.</p>}
          <Table what="Model" rows={groupUsage(lines, (l) => `${l.backend}/${l.model_id}`).map((g) => ({ ...g, name: nameOf(g.lines[0]) }))} />
          <Table what="Chat" rows={groupUsage(lines, (l) => l.conversation ?? "").map((g) => ({ ...g, name: chatOf(g.lines[0]) }))} />
        </>
      )}
    </section>
  );
}
