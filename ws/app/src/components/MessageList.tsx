import { useEffect, useRef, useState } from "react";
import { api, type HelperLog, type ThreadMessage } from "../api";
import { HelperPanel } from "./HelperPanel";
import { ToolStep } from "./ToolStep";
import { I, Icon } from "./icons";

interface Props {
  messages: ThreadMessage[];
  /** Helper agents' work, by the dispatch_agent call it was for. */
  helpers: Map<string, HelperLog>;
  streaming: string | null;
  streamingReasoning: string;
  onRegenerate: (message: string) => void;
  onInspect: (message: string) => void;
  onSelectBranch: (message: string) => void;
  onUndo: (callId: string) => void;
  busy: boolean;
  /** Models' names by id, for the label over each reply. */
  modelNames?: Map<string, string>;
}

/** A unified diff, each line tinted by what it does. */
function Diff({ text }: { text: string }) {
  return (
    <pre className="diff">
      {text.replace(/\n$/, "").split("\n").map((line, i) => {
        const kind = line.startsWith("+++") || line.startsWith("---")
          ? "file"
          : line.startsWith("@@")
            ? "hunk"
            : line.startsWith("+")
              ? "add"
              : line.startsWith("-")
                ? "del"
                : "ctx";
        return (
          <span key={i} className={`diff-${kind}`}>
            {/* Each line is a block, so an empty one still needs height. */}
            {line || " "}
          </span>
        );
      })}
    </pre>
  );
}

/**
 * Model output is rendered as plain text, never as HTML.
 * `textContent` assignment via React's children is what guarantees that: no
 * dangerouslySetInnerHTML appears anywhere in this file.
 */
function BranchNavigator({
  message,
  onSelectBranch,
}: {
  message: ThreadMessage;
  onSelectBranch: (id: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  if (message.branch_total <= 1) return null;

  const step = async (delta: number) => {
    setBusy(true);
    try {
      const siblings = await api.siblingsOf(message.id);
      const current = siblings.indexOf(message.id);
      const next = siblings[current + delta];
      if (next) onSelectBranch(next);
    } finally {
      setBusy(false);
    }
  };

  return (
    <span className="branches">
      <button
        disabled={busy || message.branch_index <= 1}
        onClick={() => void step(-1)}
        aria-label="Previous version"
      >
        <Icon d={I.chevronLeft} />
      </button>
      <span>
        {message.branch_index}/{message.branch_total}
      </span>
      <button
        disabled={busy || message.branch_index >= message.branch_total}
        onClick={() => void step(1)}
        aria-label="Next version"
      >
        <Icon d={I.chevronRight} />
      </button>
    </span>
  );
}

export function MessageList(props: Props) {
  type Result = ThreadMessage["tool_results"][number];
  // Each call shows with its result, so a tool message adds nothing of its own.
  const results = new Map<string, Result>();
  for (const m of props.messages) for (const r of m.tool_results) results.set(r.call_id, r);
  const called = new Set(props.messages.flatMap((m) => m.tool_calls.map((c) => c.call_id)));
  const last = props.messages[props.messages.length - 1]?.id;
  const edits = (r: Result | undefined) =>
    r?.edits.map((edit) => (
      <div key={edit.id} className={`file-edit ${edit.undone ? "undone" : ""}`}>
        <header>
          <code>{edit.path}</code>
          {edit.undone ? (
            <span className="muted">Undone</span>
          ) : (
            <button onClick={() => props.onUndo(edit.id)} disabled={props.busy}>
              Undo
            </button>
          )}
        </header>
        <Diff text={edit.diff} />
      </div>
    ));
  // Kept at the newest text as it arrives, until the user scrolls up to read.
  const box = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  const replying = props.streaming !== null;
  useEffect(() => {
    if (replying) pinned.current = true;
  }, [replying]);
  useEffect(() => {
    const el = box.current;
    if (el && pinned.current) el.scrollTop = el.scrollHeight;
  });
  return (
    <div
      className="messages"
      ref={box}
      onScroll={(e) => {
        const el = e.currentTarget;
        pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 4;
      }}
    >
      {props.messages.map((m) => {
        const orphans = m.tool_results.filter((r) => !called.has(r.call_id));
        if (m.role === "tool" && orphans.length === 0) return null;
        return (
        <article key={m.id} className={`message ${m.role} ${m.status}`}>
          <header>
            <span className="who">
              {m.role === "user"
                ? "You"
                : m.role === "tool"
                  ? "Tool"
                  : m.model_id
                    ? (props.modelNames?.get(m.model_id) ?? m.model_id)
                    : "Assistant"}
            </span>
            <BranchNavigator message={m} onSelectBranch={props.onSelectBranch} />
            <span className="actions">
              <button onClick={() => void navigator.clipboard.writeText(m.text)} title="Copy">
                Copy
              </button>
              {m.role === "assistant" && (
                <>
                  <button
                    disabled={props.busy}
                    onClick={() => props.onRegenerate(m.id)}
                    title="Regenerate as a new version"
                  >
                    Regenerate
                  </button>
                  <button onClick={() => props.onInspect(m.id)} title="What this model saw">
                    Inspect
                  </button>
                </>
              )}
            </span>
          </header>

          {m.reasoning && (
            <details className="reasoning">
              <summary>Reasoning</summary>
              <pre>{m.reasoning}</pre>
            </details>
          )}

          {m.skill && (
            <details className="skill-use">
              <summary>/{m.skill.name}</summary>
              <pre>{m.skill.instructions}</pre>
            </details>
          )}
          {m.text && <div className="body">{m.text}</div>}

          {m.tool_calls.length > 0 && (
            <div className="steps">
              {m.tool_calls.map((c) =>
                c.name === "dispatch_agent" ? (
                  <HelperPanel key={c.call_id} args={c.args} log={props.helpers.get(c.call_id)} running={props.busy} />
                ) : (
                  <ToolStep
                    key={c.call_id}
                    name={c.name}
                    args={c.args}
                    result={results.get(c.call_id)}
                    running={props.busy && m.id === last}
                  >
                    {edits(results.get(c.call_id))}
                  </ToolStep>
                ),
              )}
            </div>
          )}
          {orphans.map((r) => (
            <div key={r.call_id}>
              {edits(r)}
              <details className={`tool-result ${r.is_error ? "failure" : ""}`}>
                <summary>{r.is_error ? "Tool error" : "Tool result"}</summary>
                <pre>{r.text}</pre>
              </details>
            </div>
          ))}

          {m.status === "failed" && (
            <p className="failure">
              Stopped: {m.failure_reason ?? "unknown error"}. The text above is what arrived.
            </p>
          )}
          {m.status === "cancelled" && <p className="failure">Stopped by you.</p>}
        </article>
        );
      })}

      {props.streaming !== null && (
        <article className="message assistant streaming">
          <header>
            <span className="who">
              <span className="dot working" /> Writing
            </span>
          </header>
          {props.streamingReasoning && (
            <details className="reasoning" open>
              <summary>Reasoning</summary>
              <pre>{props.streamingReasoning}</pre>
            </details>
          )}
          <div className="body">
            {props.streaming}
            <span className="caret" />
          </div>
        </article>
      )}
    </div>
  );
}
