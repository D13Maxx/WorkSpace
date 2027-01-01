// Describe a system and have it drawn: over an empty canvas from the start,
// and from the Describe button to add to a drawing.

import { useEffect, useRef, useState } from "react";
import { DRAW_MODEL, api, claudeFirst, preferredModel, rememberModel, type ModelOption } from "../api";
import { drawPrompt, parseDrawing, type Drawn } from "../blueprint/draw";
import type { Blueprint } from "../blueprint/model";
import { I, Icon } from "./icons";
import { ModelGroups } from "./Settings";

/** Room for a drawing of 40 parts with their operations. */
const ANSWER_TOKENS = 8000;

export function BlueprintDraw({ bp, latest, onDrawn, onClose }: {
  bp: Blueprint;
  /** The drawing as it is by the time the model answers. */
  latest: () => Blueprint;
  /** Put the drawing on the canvas. */
  onDrawn: (drawn: Drawn, description: string) => void;
  /** Absent over an empty canvas, where it stays. */
  onClose?: () => void;
}) {
  const [desc, setDesc] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<{ parts: number; notes: string[] } | null>(null);
  const [models, setModels] = useState<ModelOption[]>([]);
  const [picked, setPicked] = useState<ModelOption | null>(null);
  useEffect(() => {
    api
      .listModels()
      .then(setModels)
      .catch(() => setModels([]));
  }, []);
  // Closed while the model was still answering: the answer is dropped.
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  // Picked here, now or before; else the one last picked in a chat, else a Claude.
  const model = picked ?? preferredModel(models, (all) => preferredModel(all, claudeFirst), DRAW_MODEL);
  const empty = !bp.parts.length;

  const draw = async () => {
    if (!model || busy || !desc.trim()) return;
    setBusy(true);
    setError(null);
    setDone(null);
    try {
      const reply = await api.askModel(model.backend, model.model_id, drawPrompt(bp), desc.trim(), ANSWER_TOKENS);
      if (!here.current) return;
      const drawn = parseDrawing(reply, latest());
      onDrawn(drawn, desc.trim());
      setDone({ parts: drawn.ids.length, notes: drawn.notes });
      setDesc("");
    } catch (e) {
      if (here.current) setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (here.current) setBusy(false);
    }
  };

  return (
    <section className={`bp-describe ${empty ? "middle" : ""}`} aria-label="Describe a system">
      <h3>{empty ? "Describe a system" : "Describe what to add"}</h3>
      {onClose && !empty && (
        <button className="icon-button bp-close" onClick={onClose} aria-label="Close">
          <Icon d={I.close} />
        </button>
      )}
      <textarea
        rows={empty ? 4 : 3}
        value={desc}
        disabled={busy}
        onChange={(e) => setDesc(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) void draw();
        }}
        placeholder={
          empty
            ? "An online bookshop. Shoppers browse and order, pay by card, and get a receipt by email. About 20 visits a second, 10 times that in a sale."
            : "Staff see the day's orders on a dashboard, and a report is made every night."
        }
        aria-label="What the system should do"
      />
      <div className="row">
        <button className="primary" onClick={() => void draw()} disabled={!desc.trim() || busy || !model} title={model ? `Asks ${model.display_name}; costs a little` : "Add a model in Settings first"}>
          {busy ? "Drawing…" : "Draw it"}
        </button>
        {model ? (
          <select
            value={`${model.backend}/${model.model_id}`}
            disabled={busy}
            onChange={(e) => {
              const m = models.find((x) => `${x.backend}/${x.model_id}` === e.target.value);
              if (!m) return;
              setPicked(m);
              rememberModel(m.backend, m.model_id, DRAW_MODEL);
            }}
            aria-label="Model that draws"
            title="Draws with this model; your chats and Build with agent keep theirs"
          >
            <ModelGroups models={models} />
          </select>
        ) : (
          <span className="muted">Needs a model: add one in Settings</span>
        )}
      </div>
      {busy && <p className="muted">This can take a minute.</p>}
      {error && <p className="failure">{error}</p>}
      {done && (
        <div role="status">
          <p>
            Drew {done.parts} parts. Press <strong>Run</strong> to check them; Ctrl+Z takes them back.
          </p>
          {done.notes.length > 0 && (
            <ul className="muted">
              {done.notes.map((n, i) => (
                <li key={i}>{n}</li>
              ))}
            </ul>
          )}
        </div>
      )}
      {empty && (
        <p className="muted">
          Or draw it yourself: drag parts here from the left (or click one), then drag from a part&apos;s right dot to another part&apos;s left dot to connect them, and press Run.
          Right-click a part or wire for its details.
        </p>
      )}
    </section>
  );
}
