import { api, type CustomLanguage } from "./api";

/** The languages the user added, by file type: loaded at start and after a change. */
let byExt = new Map<string, CustomLanguage>();
let loaded: Promise<void> = Promise.resolve();

export function loadCustomLanguages(): Promise<void> {
  loaded = load();
  return loaded;
}

/** Resolves once the latest load is done, so a file opened at start finds its server. */
export const customLanguagesLoaded = () => loaded;

async function load(): Promise<void> {
  try {
    const list = await api.customLanguages();
    byExt = new Map(list.flatMap((l) => l.extensions.map((e) => [e, l] as const)));
  } catch {
    // Outside the app (a plain browser) there are none.
  }
}

export function customLanguage(ext: string): CustomLanguage | undefined {
  return byExt.get(ext);
}
