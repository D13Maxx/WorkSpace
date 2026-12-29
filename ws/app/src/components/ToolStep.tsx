// One tool call as a line of the run: a status dot, the tool, what it was
// called on, and its result folded underneath.

/** What a call was about, in a few words: its path, command or query. */
export function callSummary(args: string): string {
  try {
    const v = JSON.parse(args) as Record<string, unknown>;
    for (const key of ["path", "command", "pattern", "query", "url", "file", "agent", "text"]) {
      if (typeof v[key] === "string" && v[key]) return v[key] as string;
    }
    const first = Object.values(v).find((x) => typeof x === "string");
    if (typeof first === "string") return first;
  } catch {
    // Not JSON: show it as it came.
  }
  return args;
}

export function ToolStep({
  name,
  args,
  result,
  running,
  children,
}: {
  name: string;
  args: string;
  result?: { text: string; is_error: boolean };
  /** The run is still going, so a call with no result yet is working. */
  running: boolean;
  /** Shown under the line, outside the fold: a file's diff. */
  children?: React.ReactNode;
}) {
  const state = result ? (result.is_error ? "failed" : "ok") : running ? "working" : "off";
  const about = callSummary(args);
  return (
    <div className="step" data-state={state}>
      <details>
        <summary title={args}>
          <span className={`dot ${state}`} />
          <code className="step-name">{name}</code>
          <span className="step-args">{about}</span>
        </summary>
        {about !== args && <pre className="step-detail">{args}</pre>}
        {result ? <pre className="step-result">{result.text}</pre> : <p className="muted step-wait">{running ? "Running" : "No result"}</p>}
      </details>
      {children}
    </div>
  );
}
