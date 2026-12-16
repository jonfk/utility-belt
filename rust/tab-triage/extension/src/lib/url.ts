// URL normalisation for duplicate detection.

/**
 * Drops the `#fragment` when it is a plain anchor: empty, or free of `/`, `=`
 * and `&`. A fragment with any of those is a client-side route or query
 * (`#/applications/alpha`, `#q=logs&t=All`) that names a different page, so
 * the URL is returned unchanged. Leaves everything else byte-for-byte.
 */
export function normalizeUrl(url: string): string {
  const hash = url.indexOf("#");
  if (hash === -1) return url;
  return /[/=&]/.test(url.slice(hash + 1)) ? url : url.slice(0, hash);
}

/**
 * Sets of tab ids that show the same page. Two tabs are duplicates when their
 * URLs are equal, or when their URLs are equal after `normalizeUrl` and their
 * titles are equal and non-empty; the title check keeps apart single-word hash
 * routes such as `#inbox` and `#sent`. Sets are the connected components of
 * that relation. Only sets with two or more tabs are returned, in order of
 * first appearance; ids inside a set keep input order. Tabs with an empty URL
 * are ignored.
 */
export function duplicateSets(tabs: readonly { id: number; url: string; title: string }[]): number[][] {
  const parent: number[] = [];
  const find = (i: number): number => {
    while (parent[i] !== i) {
      parent[i] = parent[parent[i]!]!;
      i = parent[i]!;
    }
    return i;
  };
  const union = (a: number, b: number) => {
    const ra = find(a);
    const rb = find(b);
    if (ra !== rb) parent[Math.max(ra, rb)] = Math.min(ra, rb);
  };
  const byUrl = new Map<string, number>();
  const byPage = new Map<string, number>();
  const link = (index: Map<string, number>, key: string, i: number) => {
    const first = index.get(key);
    if (first === undefined) index.set(key, i);
    else union(first, i);
  };
  tabs.forEach((tab, i) => {
    parent.push(i);
    if (!tab.url) return;
    link(byUrl, tab.url, i);
    if (tab.title) link(byPage, JSON.stringify([normalizeUrl(tab.url), tab.title]), i);
  });
  const sets = new Map<number, number[]>();
  tabs.forEach((tab, i) => {
    if (!tab.url) return;
    const root = find(i);
    const ids = sets.get(root);
    if (ids) ids.push(tab.id);
    else sets.set(root, [tab.id]);
  });
  return [...sets.values()].filter((ids) => ids.length > 1);
}

/**
 * host + path (+ query + fragment) for display, without the scheme. The
 * fragment stays: in a hash-routed app it is what tells two rows apart.
 */
export function displayUrl(url: string): { host: string; path: string } {
  try {
    const u = new URL(url);
    if (u.protocol === "http:" || u.protocol === "https:") {
      return { host: u.host, path: u.pathname + u.search + u.hash };
    }
    return { host: u.protocol.replace(/:$/, ""), path: url.slice(u.protocol.length).replace(/^\/\//, "") };
  } catch {
    return { host: "", path: url };
  }
}
