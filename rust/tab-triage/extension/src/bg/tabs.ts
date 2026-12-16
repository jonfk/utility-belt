// Thin wrappers over chrome.tabs / chrome.tabGroups with capability checks.
import type { Color, GroupMeta } from "../lib/types";
import { RpcError } from "../lib/types";

export function groupsSupported(): boolean {
  return (
    typeof chrome.tabGroups !== "undefined" &&
    typeof chrome.tabGroups?.get === "function" &&
    typeof chrome.tabs.group === "function"
  );
}

export function requireGroups(): void {
  if (!groupsSupported()) throw new RpcError("unsupported", "this browser has no tab groups API");
}

/** Maps "API missing" style failures from tab-group calls to `unsupported`. */
export async function groupCall<T>(fn: () => Promise<T>): Promise<T> {
  requireGroups();
  try {
    return await fn();
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (/not (supported|implemented|available)|is not a function|undefined/i.test(msg)) {
      throw new RpcError("unsupported", `tab groups unsupported: ${msg}`);
    }
    throw e;
  }
}

export async function tabOrNull(tabId: number): Promise<chrome.tabs.Tab | null> {
  try {
    return await chrome.tabs.get(tabId);
  } catch {
    return null;
  }
}

export const REVIEW_PATH = "review.html";

/** The open tab showing the extension's review page, if any. */
export async function findReviewTab(): Promise<chrome.tabs.Tab | null> {
  const url = chrome.runtime.getURL(REVIEW_PATH);
  const tabs = await chrome.tabs.query({});
  return tabs.find((t) => (t.url ?? t.pendingUrl ?? "").split(/[?#]/)[0] === url) ?? null;
}

export async function windowExists(windowId: number | undefined): Promise<boolean> {
  if (windowId === undefined) return false;
  try {
    await chrome.windows.get(windowId);
    return true;
  } catch {
    return false;
  }
}

export async function groupOrNull(groupId: number): Promise<chrome.tabGroups.TabGroup | null> {
  if (groupId === -1 || !groupsSupported()) return null;
  try {
    return await chrome.tabGroups.get(groupId);
  } catch {
    return null;
  }
}

export async function groupMeta(groupId: number): Promise<GroupMeta | null> {
  const g = await groupOrNull(groupId);
  return g ? { title: g.title ?? "", color: g.color as Color, collapsed: g.collapsed } : null;
}

/** Index of the first tab of a group, or -1. */
export async function groupStartIndex(groupId: number): Promise<number> {
  const tabs = await chrome.tabs.query({ groupId });
  return tabs.length === 0 ? -1 : Math.min(...tabs.map((t) => t.index));
}

export function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * Discards a tab once it has a committed URL, so a restored tab does not stay
 * loaded. Best-effort: gives up after ~15 s.
 */
export async function discardWhenCommitted(tabId: number): Promise<void> {
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    const tab = await tabOrNull(tabId);
    if (!tab || tab.active) return;
    if (tab.discarded) return;
    if (tab.url && !tab.pendingUrl) {
      try {
        await chrome.tabs.discard(tabId);
      } catch {
        // best-effort
      }
      return;
    }
    await new Promise((r) => setTimeout(r, 200));
  }
}

/**
 * Restores group membership for one tab. `groupMap` maps a group id recorded
 * at execution time to the live group that now stands in for it, so several
 * tabs of one batch that shared a vanished group end up in one recreated group.
 */
export async function regroupTab(
  tabId: number,
  oldGroupId: number,
  meta: GroupMeta | null,
  windowId: number,
  groupMap: Map<number, number>,
): Promise<void> {
  if (oldGroupId === -1 || !groupsSupported()) return;
  const mapped = groupMap.get(oldGroupId);
  if (mapped !== undefined) {
    await chrome.tabs.group({ groupId: mapped, tabIds: [tabId] });
    return;
  }
  const existing = await groupOrNull(oldGroupId);
  if (existing && existing.windowId === windowId && (meta === null || (existing.title ?? "") === meta.title)) {
    await chrome.tabs.group({ groupId: oldGroupId, tabIds: [tabId] });
    groupMap.set(oldGroupId, oldGroupId);
    return;
  }
  const gid = await chrome.tabs.group({ tabIds: [tabId], createProperties: { windowId } });
  if (meta) {
    await chrome.tabGroups.update(gid, { title: meta.title, color: meta.color as chrome.tabGroups.Color });
  }
  groupMap.set(oldGroupId, gid);
}
