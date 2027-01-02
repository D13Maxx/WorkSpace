// File paths as the system writes them (`C:\\proj\\src\\a.c`, `/home/me/proj/src/a.c`)
// and as the app does: an open folder, and a path inside it with `/`.

/** Linux paths start with a slash; a Windows one with a drive or `\\server`. */
const isLinux = (root: string) => root.startsWith("/");

/** `path` of the open folder `root`, as the system writes it. */
export function absolute(root: string, path: string): string {
  const folder = root.replace(/[\\/]+$/, "");
  const sep = isLinux(root) ? "/" : "\\";
  return path ? folder + sep + path.replace(/\//g, sep) : folder || root;
}

/** `path` relative to `root`, or null if it is outside it. Case is ignored
 *  where the system does. */
export function relativeTo(root: string, path: string): string | null {
  const r = root.replace(/\\/g, "/").replace(/\/+$/, "");
  const p = path.replace(/\\/g, "/");
  const as = (s: string) => (isLinux(root) ? s : s.toLowerCase());
  if (as(p) === as(r)) return "";
  return as(p).startsWith(as(r) + "/") ? p.slice(r.length + 1).replace(/\/+$/, "") : null;
}

/** A file as its folder and its name in it. */
export function splitFile(file: string): { root: string; path: string } {
  const cut = Math.max(file.lastIndexOf("\\"), file.lastIndexOf("/"));
  const folder = file.slice(0, cut);
  // The top of a disk is its slash too: `/`, `C:\`.
  return { root: /^([a-z]:)?$/i.test(folder) ? file.slice(0, cut + 1) : folder, path: file.slice(cut + 1) };
}
