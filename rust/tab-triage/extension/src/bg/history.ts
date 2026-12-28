// History lookups for createdAt back-fill, firstVisit and visitCount.
// Cached per URL for the life of the worker, fetched concurrently.
import { historyInfo, type HistoryInfo } from "../lib/snapshot";

const cache = new Map<string, Promise<HistoryInfo>>();
const CONCURRENCY = 32;

function lookup(url: string): Promise<HistoryInfo> {
  let p = cache.get(url);
  if (!p) {
    p = (async () => {
      if (typeof chrome.history?.getVisits !== "function" || !/^(https?|file|ftp):/.test(url)) {
        return { firstVisit: null, visitCount: null };
      }
      try {
        return historyInfo(await chrome.history.getVisits({ url }));
      } catch {
        cache.delete(url);
        return { firstVisit: null, visitCount: null };
      }
    })();
    cache.set(url, p);
  }
  return p;
}

export async function historyFor(urls: readonly string[]): Promise<Map<string, HistoryInfo>> {
  const unique = [...new Set(urls.filter((u) => u))];
  const out = new Map<string, HistoryInfo>();
  let next = 0;
  const worker = async () => {
    while (next < unique.length) {
      const url = unique[next++]!;
      out.set(url, await lookup(url));
    }
  };
  await Promise.all(Array.from({ length: Math.min(CONCURRENCY, unique.length) }, worker));
  return out;
}
