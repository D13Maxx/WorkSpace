// Collect the licences of everything Workspace ships, for its installers: most
// of these licences ask that their text goes along with the program.
//
//   node ws/app/scripts/build-licenses.mjs
//
// Output: ws/app/src-tauri/licenses/THIRD-PARTY-LICENSES.txt (gitignored).
// Reads the packages already downloaded; run `npm ci` first. Reverse Engineer
// Anything and the Understand-Anything pipeline carry their own licences.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const app = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const run = (cmd, args, cwd) => execFileSync(cmd, args, { cwd, encoding: "utf8", maxBuffer: 1 << 28 });
const isLicence = (name) => /^(licen[cs]e|copying|notice|copyright|unlicense)/i.test(name);
/** The licence files right in `dir`. */
const texts = (dir) =>
  fs
    .readdirSync(dir, { withFileTypes: true })
    .filter((e) => e.isFile() && isLicence(e.name))
    .map((e) => fs.readFileSync(path.join(dir, e.name), "utf8").trim());

// Rust: what ws-app links on this system, and the C libraries some build in.
const host = run("rustc", ["-vV"]).match(/^host: (.+)$/m)[1];
const meta = JSON.parse(run("cargo", ["metadata", "--format-version", "1", "--locked", "--filter-platform", host], path.join(app, "src-tauri")));
const packages = new Map(meta.packages.map((p) => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
const C_SOURCE = { "openssl-src": "openssl", "libsqlite3-sys": "sqlcipher", "rquickjs-sys": "quickjs" };
const linked = new Set();
const visit = (id) => {
  if (linked.has(id)) return;
  linked.add(id);
  for (const d of nodes.get(id).deps) {
    if (d.dep_kinds.some((k) => k.kind === null) || packages.get(d.pkg).name in C_SOURCE) visit(d.pkg);
  }
};
visit(meta.packages.find((p) => p.name === "ws-app").id);

const all = [];
for (const id of linked) {
  const p = packages.get(id);
  if (!p.source) continue; // Workspace's own.
  const dir = path.dirname(p.manifest_path);
  const inner = C_SOURCE[p.name];
  all.push({
    name: `${p.name} ${p.version}`,
    licence: p.license ?? "see below",
    from: p.repository ?? p.homepage ?? `https://crates.io/crates/${p.name}`,
    by: p.authors.join(", "),
    texts: [...texts(dir), ...(inner ? texts(path.join(dir, inner)) : [])],
  });
}

// JavaScript: what the page is built from.
const lock = JSON.parse(fs.readFileSync(path.join(app, "package-lock.json"), "utf8"));
for (const [at, p] of Object.entries(lock.packages)) {
  const dir = path.join(app, at);
  if (!at || p.dev || !fs.existsSync(dir)) continue; // Optional ones for other systems are not there.
  const own = JSON.parse(fs.readFileSync(path.join(dir, "package.json"), "utf8"));
  all.push({
    name: `${own.name} ${own.version}`,
    licence: own.license ?? "see below",
    from: own.repository?.url ?? own.repository ?? own.homepage ?? `https://www.npmjs.com/package/${own.name}`,
    by: own.author?.name ?? own.author ?? "",
    texts: texts(dir),
  });
}

// A licence Workspace has not been checked against stops the release.
const KNOWN = /^(MIT|MIT-0|Apache-2\.0|BSD-[23]-Clause|0BSD|ISC|Zlib|Unlicense|CC0-1\.0|BSL-1\.0|Unicode-3\.0|MPL-2\.0|OFL-1\.1|BlueOak-1\.0\.0|CDLA-Permissive-2\.0|LLVM-exception)$/;
const strange = all.filter((e) => !e.licence.split(/[\s()/]+/).filter((w) => w && !/^(OR|AND|WITH)$/i.test(w)).every((w) => KNOWN.test(w)));
if (strange.length) throw new Error(`Look at these licences first: ${strange.map((e) => `${e.name} (${e.licence})`).join(", ")}`);

all.sort((a, b) => a.name.localeCompare(b.name));
// The same text is written once, under everything that uses it.
const shared = new Map();
for (const e of all) for (const t of new Set(e.texts)) shared.set(t, [...(shared.get(t) ?? []), e.name]);
const rule = "=".repeat(78);
const out = [
  "Workspace is built with the work of others, listed here with their licences.",
  "",
  ...all.map((e) => `${e.name}\n    ${e.licence}${e.by ? `, by ${e.by}` : ""}\n    ${e.from}`),
  "",
  ...[...shared].map(([text, names]) => `${rule}\n${names.join("\n")}\n${rule}\n\n${text}\n`),
].join("\n");
const dir = path.join(app, "src-tauri", "licenses");
fs.mkdirSync(dir, { recursive: true });
fs.writeFileSync(path.join(dir, "THIRD-PARTY-LICENSES.txt"), out);
console.log(`licences of ${all.length} packages, ${shared.size} texts; without a text of their own: ${all.filter((e) => !e.texts.length).map((e) => e.name).join(", ") || "none"}`);
