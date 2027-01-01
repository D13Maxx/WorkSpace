// Undo and redo for a drawing, and copying some of its parts, to paste here or
// in another blueprint's window.

import { blueprintText, connectorTypes, parseBlueprint, partTypes, readableId, type Blueprint } from "./model.ts";

/** Steps kept while the window is open. */
export const STEPS = 100;

export interface History {
  /** The drawing before each step, oldest first. */
  past: Blueprint[];
  /** What was undone, next to redo last. */
  future: Blueprint[];
  /** What the last step was part of (a drag, typing in one part's details), and when. */
  key: string | null;
  at: number;
}

export const emptyHistory = (): History => ({ past: [], future: [], key: null, at: 0 });

/** Note that `before` is about to change. Changes with the same `key`, each
 *  within `gap` ms of the last, are one step. */
export function record(h: History, before: Blueprint, now: number, key: string | null = null, gap = 1000): History {
  if (key !== null && key === h.key && now - h.at <= gap && h.past.length) return { ...h, future: [], at: now };
  return { past: [...h.past, before].slice(-STEPS), future: [], key, at: now };
}

type Moved = { history: History; bp: Blueprint } | null;

export function undo(h: History, current: Blueprint): Moved {
  const bp: Blueprint | undefined = h.past[h.past.length - 1];
  return bp ? { bp, history: { past: h.past.slice(0, -1), future: [...h.future, current], key: null, at: 0 } } : null;
}

export function redo(h: History, current: Blueprint): Moved {
  const bp: Blueprint | undefined = h.future[h.future.length - 1];
  return bp ? { bp, history: { past: [...h.past, current], future: h.future.slice(0, -1), key: null, at: 0 } } : null;
}

/** The parts `ids` and the wires between them, as text: a small blueprint of its own. */
export function copyParts(bp: Blueprint, ids: Iterable<string>): string {
  const chosen = new Set(ids);
  return blueprintText({
    ...bp,
    // The code belongs to the original; a copy is built anew.
    parts: bp.parts.filter((p) => chosen.has(p.id)).map(({ code: _code, ...p }) => p),
    wires: bp.wires.filter((w) => chosen.has(w.from) && chosen.has(w.to)),
    sandbox: undefined,
    built: undefined,
    handed: undefined,
  });
}

/** "API 2" after "API", past any name already used. */
export function freshLabel(label: string, taken: Set<string>): string {
  if (!taken.has(label)) return label;
  const base = label.replace(/ \d+$/, "");
  let n = 2;
  while (taken.has(`${base} ${n}`)) n++;
  return `${base} ${n}`;
}

/** Add copied parts to the drawing, a little aside; null if `text` holds none. */
export function pasteParts(bp: Blueprint, text: string): { bp: Blueprint; ids: string[] } | null {
  let from: Blueprint;
  try {
    from = parseBlueprint(text, "");
  } catch {
    return null; // Some other text.
  }
  if (!from.parts.length) return null;

  const labels = new Set(bp.parts.map((p) => p.label));
  const taken = bp.parts.map((p) => p.id);
  const renamed = new Map<string, string>();
  // Step aside until no pasted part lands exactly on another.
  let shift = 0;
  const covers = () => from.parts.some((p) => bp.parts.some((q) => q.x === p.x + shift && q.y === p.y + shift));
  while (covers()) shift += 40;
  const parts = from.parts.map((p) => {
    const label = freshLabel(p.label, labels);
    labels.add(label);
    const id = readableId(label, taken);
    taken.push(id);
    renamed.set(p.id, id);
    return { ...p, id, label, x: p.x + shift, y: p.y + shift };
  });
  const wireIds = bp.wires.map((w) => w.id);
  const wires = from.wires
    .filter((w) => renamed.has(w.from) && renamed.has(w.to))
    .map((w) => {
      const [a, b] = [renamed.get(w.from)!, renamed.get(w.to)!];
      const id = readableId(`${a}-${b}`, wireIds);
      wireIds.push(id);
      return { ...w, id, from: a, to: b };
    });
  const missing = <T extends { id: string }>(theirs: T[], ours: { id: string }[]) => theirs.filter((t) => !ours.some((o) => o.id === t.id));
  return {
    ids: parts.map((p) => p.id),
    bp: {
      ...bp,
      parts: [...bp.parts, ...parts],
      wires: [...bp.wires, ...wires],
      customParts: [...bp.customParts, ...missing(from.customParts, partTypes(bp))],
      customConnectors: [...bp.customConnectors, ...missing(from.customConnectors, connectorTypes(bp))],
    },
  };
}
