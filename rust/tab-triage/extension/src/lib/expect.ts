// batch.submit's `expect`: what the caller last saw, checked against now.
import { normalizeUrl } from "./url";
import { RpcError } from "./types";

export interface Expect {
  browserRun?: string;
  urls?: Record<string, string>;
}

/** How many changed tabs a `stale` message lists. */
export const STALE_LIST_MAX = 10;

function bad(message: string): never {
  throw new RpcError("invalid_params", message);
}

/** Parses `expect`; absent → undefined. Throws invalid_params. */
export function parseExpect(raw: unknown): Expect | undefined {
  if (raw === undefined || raw === null) return undefined;
  if (typeof raw !== "object" || Array.isArray(raw)) bad("expect must be an object");
  const r = raw as Record<string, unknown>;
  const out: Expect = {};
  if (r.browserRun !== undefined && r.browserRun !== null) {
    if (typeof r.browserRun !== "string") bad("expect.browserRun must be a string");
    out.browserRun = r.browserRun;
  }
  if (r.urls !== undefined && r.urls !== null) {
    if (typeof r.urls !== "object" || Array.isArray(r.urls)) bad("expect.urls must be an object");
    const urls: Record<string, string> = {};
    for (const [k, v] of Object.entries(r.urls as Record<string, unknown>)) {
      if (typeof v !== "string") bad(`expect.urls[${JSON.stringify(k)}] must be a string`);
      urls[k] = v;
    }
    out.urls = urls;
  }
  return out;
}

/**
 * The `stale` message for a submit, or null when what the caller expected
 * still holds. `currentUrls` maps each tab id named by the call's batches to
 * its URL now; tabs without an entry in `expect.urls` are not checked, and
 * fragments are ignored on both sides.
 */
export function staleMessage(
  expect: Expect | undefined,
  browserRun: string,
  currentUrls: ReadonlyMap<number, string>,
): string | null {
  if (!expect) return null;
  if (expect.browserRun !== undefined && expect.browserRun !== browserRun) {
    return "the browser restarted or the extension was reloaded since the snapshot, so its tab ids may now name other tabs";
  }
  const changed: string[] = [];
  for (const [id, now] of currentUrls) {
    const was = expect.urls?.[String(id)];
    if (was === undefined || normalizeUrl(was) === normalizeUrl(now)) continue;
    changed.push(`tab ${id}: expected ${was}, now ${now}`);
  }
  if (changed.length === 0) return null;
  const shown = changed.slice(0, STALE_LIST_MAX).map((l) => `  ${l}`);
  if (changed.length > STALE_LIST_MAX) shown.push(`  … and ${changed.length - STALE_LIST_MAX} more`);
  const n = changed.length;
  return `${n} tab${n === 1 ? "" : "s"} changed since the snapshot:\n${shown.join("\n")}`;
}
