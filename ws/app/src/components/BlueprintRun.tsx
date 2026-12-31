// Run's panel under the canvas: which scenario, a timeline to play or drag,
// what this run showed, and what the drawing itself has wrong, with fixes.

import { useEffect, type ReactNode } from "react";
import { ms, rate, value, type Blueprint, type Finding, type Fix, type SimResult } from "../blueprint/model";
import { FROM, UNTIL, clock, type Frame, type Scenario, type Timeline } from "../blueprint/timeline";
import { I, Icon } from "./icons";

/** What the run is set to; the parts that fail are kept beside it. */
export type Setup = Pick<Scenario, "kind" | "scale" | "seconds">;

const KINDS: [Scenario["kind"], string][] = [
  ["steady", "Steady traffic"],
  ["spike", "Traffic spike"],
  ["growth", "Slow growth"],
  ["outage", "A part goes down"],
];
const LENGTHS: [number, string][] = [
  [120, "2 minutes"],
  [600, "10 minutes"],
  [3600, "1 hour"],
];
/** How long playing a run takes, whatever its length, and how often it moves on (ms). */
const PLAY = 15_000;
const TICK = 50;

const whole = (n: number) => Math.round(n).toLocaleString("en-US");

/** One measure over the run: a line, with the moment shown marked. */
function Chart({ label, frames, seconds, at, of, max, now, band }: {
  label: string;
  frames: Frame[];
  seconds: number;
  at: number;
  of: (f: Frame) => number;
  max: number;
  now: string;
  band: boolean;
}) {
  const x = (t: number) => (t / seconds) * 100;
  const y = (v: number) => 30 - (max > 0 ? Math.min(1, v / max) : 0) * 28;
  const line = frames.map((f, i) => `${i ? "L" : "M"}${x(f.t).toFixed(2)} ${y(of(f)).toFixed(2)}`).join("");
  return (
    <>
      <span className="muted">{label}</span>
      <svg className="bp-chart" viewBox="0 0 100 32" preserveAspectRatio="none" aria-hidden="true">
        {band && <rect className="band" x={x(FROM)} width={x(UNTIL - FROM)} y={0} height={32} />}
        <path className="base" d="M0 30H100" />
        <path className="line" d={line} />
        <path className="playhead" d={`M${x(at)} 0V32`} />
      </svg>
      <span className="bp-chart-now">{now}</span>
    </>
  );
}

export function BlueprintRun({ bp, sim, run, frame, setup, onSetup, down, onDown, at, onAt, playing, onPlaying, onPick, onFix }: {
  bp: Blueprint;
  /** The instant check: of the drawing as it is, or at the steady load chosen. */
  sim: SimResult;
  run: Timeline;
  frame: Frame;
  setup: Setup;
  onSetup: (s: Setup) => void;
  down: Set<string>;
  onDown: (ids: string[]) => void;
  at: number;
  onAt: (f: (t: number) => number) => void;
  playing: boolean;
  onPlaying: (on: boolean) => void;
  onPick: (id: string) => void;
  onFix: (fix: Fix) => void;
}) {
  const { kind, scale, seconds } = setup;
  useEffect(() => {
    if (!playing) return;
    const timer = setInterval(() => onAt((t) => Math.min(seconds, t + (seconds * TICK) / PLAY)), TICK);
    return () => clearInterval(timer);
  }, [playing, seconds, onAt]);
  useEffect(() => {
    if (playing && at >= seconds) onPlaying(false);
  }, [playing, at, seconds, onPlaying]);

  const label = (id: string) => bp.parts.find((p) => p.id === id)?.label ?? id;
  const canFail = bp.parts.filter((p) => !(value(bp, p, "source") > 0));
  const top = (of: (f: Frame) => number) => run.frames.reduce((m, f) => Math.max(m, of(f)), 0);
  const band = kind === "spike" || kind === "outage";
  const chart = { frames: run.frames, seconds, at, band };

  const list = (findings: Finding[], tag: (f: Finding) => ReactNode) => (
    <ul className="bp-findings">
      {findings.map((f, i) => (
        <li key={i} className={f.level}>
          <button className="link-button" onClick={() => f.parts[0] && onPick(f.parts[0])} disabled={!f.parts.length}>
            {tag(f)}
            {f.text}
          </button>
          {f.fix && (
            <button className="bp-fix" onClick={() => onFix(f.fix!)} title="Change the drawing (Ctrl+Z undoes it)">
              {f.fix.label}
            </button>
          )}
        </li>
      ))}
    </ul>
  );

  return (
    <section className="bp-results" aria-label="Simulation results">
      <div className="bp-results-bar">
        <select
          value={kind}
          aria-label="Scenario"
          onChange={(e) => {
            const next = e.target.value as Scenario["kind"];
            onSetup({ kind: next, seconds, scale: next === "spike" || next === "growth" ? 5 : 1 });
          }}
        >
          {KINDS.map(([k, name]) => (
            <option key={k} value={k}>
              {name}
            </option>
          ))}
        </select>
        {kind === "outage" ? (
          <select value={[...down][0] ?? ""} onChange={(e) => onDown([e.target.value])} aria-label="The part that goes down">
            {!down.size && <option value="">Choose a part</option>}
            {canFail.map((p) => (
              <option key={p.id} value={p.id}>
                {p.label}
              </option>
            ))}
          </select>
        ) : (
          <label className="bp-scale">
            {kind === "steady" ? "Load" : kind === "spike" ? "Jumps to" : "Grows to"} ×{scale < 1 ? scale.toFixed(2) : scale.toFixed(1)}
            {/* Logarithmic, 0.1× to 50×. */}
            <input
              type="range"
              min={-1}
              max={Math.log10(50)}
              step={0.01}
              value={Math.log10(scale)}
              onChange={(e) => onSetup({ ...setup, scale: 10 ** Number(e.target.value) })}
              aria-label="Load multiplier"
            />
          </label>
        )}
        <select value={seconds} onChange={(e) => onSetup({ ...setup, seconds: Number(e.target.value) })} aria-label="How long the run is">
          {LENGTHS.map(([n, name]) => (
            <option key={n} value={n}>
              {name}
            </option>
          ))}
        </select>
      </div>

      <div className="bp-timeline">
        <button
          onClick={() => {
            if (!playing && at >= seconds) onAt(() => 0);
            onPlaying(!playing);
          }}
        >
          <Icon d={playing ? I.pause : I.play} />
          {playing ? "Pause" : "Play"}
        </button>
        <input
          type="range"
          min={0}
          max={seconds}
          step={0.25}
          value={at}
          onChange={(e) => {
            const t = Number(e.target.value);
            onPlaying(false);
            onAt(() => t);
          }}
          aria-label="Moment in the run"
          aria-valuetext={clock(at)}
        />
        <span className="bp-chart-now">
          {clock(at)} / {clock(seconds)}
        </span>
        <Chart {...chart} label="Requests" of={(f) => f.arriving} max={top((f) => f.arriving)} now={`${rate(frame.arriving)}/s`} />
        <Chart {...chart} label="Succeed" of={(f) => f.ok} max={1} now={`${(frame.ok * 100).toFixed(frame.ok < 1 && frame.ok > 0.99 ? 2 : 0)}%`} />
        <Chart {...chart} label="Waiting" of={(f) => f.waiting} max={top((f) => f.waiting)} now={whole(frame.waiting)} />
      </div>

      {run.notes.length > 0 && (
        <>
          <h4>In this run</h4>
          {list(run.notes, () => null)}
        </>
      )}
      <h4>In the drawing</h4>
      <ul className="bp-entries">
        {sim.entries.map((e) => (
          <li key={e.part}>
            From <strong>{label(e.part)}</strong>, steadily: {rate(e.rps)} req/s, {ms(e.latency)} each,{" "}
            <span className={e.ok < 0.99 ? "failure" : "ok"}>{(e.ok * 100).toFixed(1)}% succeed</span>
          </li>
        ))}
      </ul>
      {sim.findings.length === 0 ? (
        <p className="muted">No problems found.</p>
      ) : (
        list(sim.findings, (f) => <span className="bp-tag">{f.area === "bug" ? "Bug" : f.area === "scale" ? "Scaling" : "Deploy"}</span>)
      )}
    </section>
  );
}
