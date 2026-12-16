// URL normalisation for duplicate detection.

/** Drops the `#fragment`. Leaves everything else byte-for-byte. */
export function normalizeUrl(url: string): string {
  const hash = url.indexOf("#");
  return hash === -1 ? url : url.slice(0, hash);
}

/**
 * Sets of tab ids whose URLs are equal after dropping the fragment.
 * Only sets with two or more tabs are returned, in order of first appearance;
 * ids inside a set keep input order. Tabs with an empty URL are ignored.
 */
export function duplicateSets(tabs: readonly { id: number; url: string }[]): number[][] {
  const byUrl = new Map<string, number[]>();
  for (const tab of tabs) {
    if (!tab.url) continue;
    const key = normalizeUrl(tab.url);
    const ids = byUrl.get(key);
    if (ids) ids.push(tab.id);
    else byUrl.set(key, [tab.id]);
  }
  return [...byUrl.values()].filter((ids) => ids.length > 1);
}

/** host + path (+ query) for display, without the scheme. */
export function displayUrl(url: string): { host: string; path: string } {
  try {
    const u = new URL(url);
    if (u.protocol === "http:" || u.protocol === "https:") {
      return { host: u.host, path: u.pathname + u.search };
    }
    return { host: u.protocol.replace(/:$/, ""), path: url.slice(u.protocol.length).replace(/^\/\//, "") };
  } catch {
    return { host: "", path: url };
  }
}
