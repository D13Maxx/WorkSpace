import { useState, type KeyboardEvent } from "react";

interface Props {
  /** `coordinate`: the model plans in .ws/plan.md and dispatches workers. */
  onSend: (text: string, coordinate: boolean) => void;
  onStop: () => void;
  busy: boolean;
  /** The chat's model cannot use tools through its connection. */
  chatOnly: boolean;
  /** It cannot lead a team, whether or not it has tools. */
  alone: boolean;
  /** The team's picked models that can no longer be used. */
  badPicks: string[];
  onFixPicks: () => void;
}

export function Composer({ onSend, onStop, busy, chatOnly, alone, badPicks, onFixPicks }: Props) {
  const [text, setText] = useState("");
  const [ticked, setCoordinate] = useState(false);
  const coordinate = ticked && !alone;

  // With Coordinate on, an empty message carries on with the saved plan.
  const canSend = !!text.trim() || coordinate;

  const send = () => {
    if (!canSend || busy) return;
    setText("");
    onSend(text.trim(), coordinate);
  };

  // Enter sends, Shift+Enter is a newline, Esc stops.
  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      send();
    } else if (e.key === "Escape" && busy) {
      e.preventDefault();
      onStop();
    }
  };

  const placeholder = busy
    ? "Writing · Esc to stop"
    : coordinate
      ? "A task for the team, or send empty to carry on with its plan"
      : "Message";

  return (
    <>
      {chatOnly && (
        <div className="status-banner" role="status">
          This model can only chat here: it cannot read or change files, or run commands. For that, pick a Claude, GPT or Gemini model, or one
          from an endpoint such as OpenRouter.
        </div>
      )}
      {coordinate && badPicks.length > 0 && (
        <div className="warn-block composer-warning" role="status">
          Workers on these models will fail, as their provider no longer offers them: {badPicks.join(", ")}.{" "}
          <button onClick={onFixPicks}>Pick others</button>
        </div>
      )}
      <div className="composer">
        <textarea
          value={text}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={onKeyDown}
          placeholder={placeholder}
          rows={3}
          aria-label="Message"
        />
        <div className="composer-actions">
          <label
            className="coordinate-toggle"
            title={
              alone
                ? "This model works alone: pick a larger one for a team"
                : "The model plans the task in .ws/plan.md, sends workers to do the parts side by side, checks their work and keeps the plan up to date"
            }
          >
            <input type="checkbox" checked={coordinate} disabled={alone} onChange={(e) => setCoordinate(e.target.checked)} />
            Coordinate
          </label>
          {busy ? (
            <button className="stop" onClick={onStop}>
              Stop
            </button>
          ) : (
            <button className="primary" onClick={send} disabled={!canSend}>
              Send
            </button>
          )}
        </div>
      </div>
    </>
  );
}
