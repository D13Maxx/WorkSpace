import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type CustomLanguage, type LanguagePacks } from "../api";
import { loadCustomLanguages } from "../customLanguages";

/**
 * Language packs: what is on this computer, and installing what is missing
 * with winget. In Settings, and alone in the window the installer opens.
 */
export function Languages({ setup = false }: { setup?: boolean }) {
  const [packs, setPacks] = useState<LanguagePacks | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState<string | null>(null);
  const [lines, setLines] = useState<Record<string, string>>({});
  const [failed, setFailed] = useState<Record<string, string>>({});
  const [installed, setInstalled] = useState(false);

  const refresh = () =>
    api.languagePacks().then((p) => {
      setPacks(p);
      return p;
    });

  useEffect(() => {
    refresh().then((p) => {
      // Core is needed by the rest: chosen from the start when it is missing.
      const core = p.packs.find((k) => k.id === "core");
      if (core && core.parts.some((x) => !x.present)) setChosen(new Set(["core"]));
    });
    const stop = listen<{ pack: string; line: string }>("language-pack-progress", ({ payload }) =>
      setLines((l) => ({ ...l, [payload.pack]: payload.line })),
    );
    return () => {
      stop.then((f) => f());
    };
  }, []);

  if (!packs) return <p className="muted">Checking what is installed…</p>;

  const complete = (id: string) => packs.packs.find((p) => p.id === id)?.parts.every((x) => x.present) ?? true;
  const toggle = (id: string, on: boolean) =>
    setChosen((c) => {
      const next = new Set(c);
      if (on) next.add(id);
      else next.delete(id);
      return next;
    });

  const install = async () => {
    // In the packs' order, so Core's Node.js is there before the npm-based parts.
    const order = packs.packs.map((p) => p.id).filter((id) => chosen.has(id));
    setFailed({});
    for (const id of order) {
      setBusy(id);
      try {
        await api.installLanguagePack(id);
      } catch (e) {
        setFailed((f) => ({ ...f, [id]: String(e) }));
      }
    }
    setBusy(null);
    setChosen(new Set());
    setInstalled(true);
    await refresh();
  };

  return (
    <div className="languages">
      {!packs.can_install && (
        <p className="muted">
          Workspace installs these with winget on Windows and with apt on Ubuntu and Debian. Here,
          install the programs listed with your package manager.
        </p>
      )}
      {packs.packs.map((pack) => {
        const done = complete(pack.id);
        return (
          <div key={pack.id} className="language-pack">
            <label className="language-head">
              <input
                type="checkbox"
                checked={done || chosen.has(pack.id)}
                disabled={done || busy !== null || !(packs.can_install || pack.custom)}
                onChange={(e) => toggle(pack.id, e.target.checked)}
              />
              <span className="language-name">{pack.name}</span>
              {done ? <span className="ok">installed</span> : busy === pack.id && <span className="muted">installing…</span>}
              {pack.custom && !setup && (
                <button
                  className="linklike"
                  disabled={busy !== null}
                  onClick={async () => {
                    await api.removeLanguage(pack.id);
                    await loadCustomLanguages();
                    await refresh();
                  }}
                >
                  Remove
                </button>
              )}
            </label>
            <p className="muted">{pack.about}</p>
            <ul className="language-parts">
              {pack.parts.map((part) => (
                <li key={part.name} className={part.present ? "ok" : "muted"}>
                  <span className={`dot ${part.present ? "ok" : "off"}`} /> {part.name}
                </li>
              ))}
            </ul>
            {busy === pack.id && lines[pack.id] && <p className="language-line">{lines[pack.id]}</p>}
            {failed[pack.id] && <p className="failure">{failed[pack.id]}</p>}
          </div>
        );
      })}
      {(packs.can_install || packs.packs.some((p) => p.custom)) && (
        <div className="row">
          <button className="primary" disabled={busy !== null || chosen.size === 0} onClick={() => void install()}>
            {busy ? "Installing…" : "Install selected"}
          </button>
          {setup && (
            <button disabled={busy !== null} onClick={() => window.close()}>
              {installed || chosen.size === 0 ? "Done" : "Skip"}
            </button>
          )}
        </div>
      )}
      {packs.can_install && (
        <p className="muted">
          Some installers ask for admin rights. Workspace finds newly installed tools after you restart it.
        </p>
      )}
      {!setup && <AddLanguage onAdded={refresh} />}
    </div>
  );
}

const EMPTY = { name: "", extensions: "", install: "", check: "", server: "" };

/** A language not in the list: its file types, how to install it, and its language server. */
function AddLanguage({ onAdded }: { onAdded: () => Promise<unknown> }) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState(EMPTY);
  const [note, setNote] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const field = (key: keyof typeof EMPTY) => ({
    value: draft[key],
    onChange: (e: { target: { value: string } }) => setDraft({ ...draft, [key]: e.target.value }),
    spellCheck: false,
  });

  if (!open)
    return (
      <div className="addon-actions">
        <button onClick={() => setOpen(true)}>Add a language</button>
        {note && <span className="muted">{note}</span>}
      </div>
    );

  return (
    <form
      className="addon-form"
      onSubmit={async (e) => {
        e.preventDefault();
        const language: CustomLanguage = {
          id: "",
          name: draft.name,
          extensions: draft.extensions.split(/[\s,]+/),
          install: draft.install.split("\n"),
          check: draft.check,
          server: draft.server,
        };
        setSaving(true);
        try {
          await api.addLanguage(language);
          await loadCustomLanguages();
          await onAdded();
          setDraft(EMPTY);
          setOpen(false);
          setNote(`Added ${draft.name.trim()}. Tick it above to install.`);
        } catch (err) {
          setNote(String(err));
        } finally {
          setSaving(false);
        }
      }}
    >
      <label>
        Name
        <input {...field("name")} placeholder="Zig" />
      </label>
      <label>
        File types <span className="muted">separated by spaces or commas</span>
        <input {...field("extensions")} placeholder="zig" />
      </label>
      <label>
        Install commands <span className="muted">one per line, run in order {navigator.userAgent.includes("Windows") ? "by cmd" : "by sh"}</span>
        <textarea
          rows={3}
          {...field("install")}
          placeholder={"winget install -e --id zig.zig --accept-package-agreements --accept-source-agreements\nwinget install -e --id zigtools.zls --accept-package-agreements --accept-source-agreements"}
        />
      </label>
      <label>
        Program to check for <span className="muted">its presence means the language is installed</span>
        <input {...field("check")} placeholder="zig" />
      </label>
      <label>
        Language server <span className="muted">the command that starts it, if any</span>
        <input {...field("server")} placeholder="zls" />
      </label>
      {note && <p className="muted">{note}</p>}
      <p className="muted">Workspace shows you the commands in a system dialog before it saves them.</p>
      <div className="row">
        <button className="primary" type="submit" disabled={saving}>
          {saving ? "Waiting for you to confirm…" : "Add language"}
        </button>
        <button type="button" onClick={() => setOpen(false)} disabled={saving}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** The window the installer opens to choose languages; closing it ends setup. */
export function LanguagesWindow() {
  return (
    <main className="languages-window">
      <h2>Choose your languages</h2>
      <p className="muted">
        Workspace is installed. Pick the languages you will use and it installs what they need: compilers,
        debuggers and language servers. You can change this later in Settings → Languages.
      </p>
      <Languages setup />
    </main>
  );
}
