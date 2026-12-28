// Snapshot assembly and ledger maintenance from plain inputs.
import { duplicateSets, normalizeUrl } from "./url";
import type { Color, GroupInfo, Ledger, LedgerEntry, SessionSummary, Snapshot, Tab, WindowInfo } from "./types";

/** The subset of chrome.tabs.Tab the snapshot reads. */
export interface RawTab {
  id?: number | undefined;
  windowId: number;
  index: number;
  groupId?: number | undefined;
  url?: string | undefined;
  pendingUrl?: string | undefined;
  title?: string | undefined;
  favIconUrl?: string | undefined;
  pinned: boolean;
  active: boolean;
  audible?: boolean | undefined;
  mutedInfo?: { muted: boolean } | undefined;
  discarded: boolean;
  frozen?: boolean | undefined;
  incognito: boolean;
  status?: string | undefined;
  lastAccessed?: number | undefined;
  openerTabId?: number | undefined;
}
export interface RawWindow {
  id?: number | undefined;
  focused: boolean;
  state?: string | undefined;
  type?: string | undefined;
  incognito: boolean;
}
export interface RawGroup {
  id: number;
  windowId: number;
  title?: string | undefined;
  color: string;
  collapsed: boolean;
}
export interface HistoryInfo {
  firstVisit: number | null;
  visitCount: number | null;
}

export function tabUrl(tab: RawTab): string {
  return tab.url || tab.pendingUrl || "";
}

export function buildTab(
  raw: RawTab,
  ledger: LedgerEntry | undefined,
  history: HistoryInfo | undefined,
  bookmarkedIn: readonly string[] = [],
): Tab {
  let createdAt: number | null = null;
  let createdAtSource: Tab["createdAtSource"] = null;
  if (ledger?.createdAt != null) {
    createdAt = ledger.createdAt;
    createdAtSource = "ledger";
  } else if (history?.firstVisit != null) {
    createdAt = history.firstVisit;
    createdAtSource = "history";
  }
  return {
    id: raw.id ?? -1,
    windowId: raw.windowId,
    index: raw.index,
    groupId: raw.groupId ?? -1,
    url: tabUrl(raw),
    title: raw.title ?? "",
    pinned: raw.pinned,
    active: raw.active,
    audible: raw.audible ?? false,
    muted: raw.mutedInfo?.muted ?? false,
    discarded: raw.discarded,
    frozen: raw.frozen ?? false,
    incognito: raw.incognito,
    status: raw.status ?? null,
    lastAccessed: raw.lastAccessed ?? null,
    openerTabId: raw.openerTabId ?? null,
    createdAt,
    createdAtSource,
    openedFromUrl: ledger?.openedFromUrl ?? null,
    openedFromTitle: ledger?.openedFromTitle ?? null,
    activations: ledger?.activations ?? 0,
    firstVisit: history?.firstVisit ?? null,
    visitCount: history?.visitCount ?? null,
    bookmarkedIn: [...bookmarkedIn],
  };
}

export interface SnapshotInputs {
  now: number;
  browserRun: string;
  windows: readonly RawWindow[];
  groups: readonly RawGroup[];
  tabs: readonly RawTab[];
  ledger: Ledger;
  history: ReadonlyMap<string, HistoryInfo>;
  /** From `bookmarkFolderIndex`: fragment-less URL → folder paths. */
  bookmarks: ReadonlyMap<string, readonly string[]>;
  session: SessionSummary | null;
}

export function assembleSnapshot(inp: SnapshotInputs): Snapshot {
  const tabs = inp.tabs
    .filter((t) => t.id !== undefined)
    .slice()
    .sort((a, b) => a.windowId - b.windowId || a.index - b.index)
    .map((t) =>
      buildTab(t, inp.ledger[String(t.id)], inp.history.get(tabUrl(t)), inp.bookmarks.get(normalizeUrl(tabUrl(t)))),
    );
  const perWindow = new Map<number, number>();
  const perGroup = new Map<number, number>();
  for (const t of tabs) {
    perWindow.set(t.windowId, (perWindow.get(t.windowId) ?? 0) + 1);
    if (t.groupId !== -1) perGroup.set(t.groupId, (perGroup.get(t.groupId) ?? 0) + 1);
  }
  const windows: WindowInfo[] = inp.windows
    .filter((w) => w.id !== undefined)
    .map((w) => ({
      id: w.id!,
      focused: w.focused,
      state: w.state ?? null,
      type: w.type ?? null,
      incognito: w.incognito,
      tabCount: perWindow.get(w.id!) ?? 0,
    }));
  const groups: GroupInfo[] = inp.groups.map((g) => ({
    id: g.id,
    windowId: g.windowId,
    title: g.title ?? "",
    color: g.color as Color,
    collapsed: g.collapsed,
    tabCount: perGroup.get(g.id) ?? 0,
  }));
  return {
    capturedAt: inp.now,
    browserRun: inp.browserRun,
    windows,
    groups,
    tabs,
    duplicates: duplicateSets(tabs),
    session: inp.session,
  };
}

/** Summarises history visits into first visit and count. */
export function historyInfo(visits: readonly { visitTime?: number | undefined }[]): HistoryInfo {
  if (visits.length === 0) return { firstVisit: null, visitCount: 0 };
  let first: number | null = null;
  for (const v of visits) {
    if (v.visitTime !== undefined && (first === null || v.visitTime < first)) first = v.visitTime;
  }
  return { firstVisit: first === null ? null : Math.round(first), visitCount: visits.length };
}

// -------------------------------------------------------------------- ledger

export function ledgerOnCreated(
  ledger: Ledger,
  tab: { id: number; url: string },
  opener: { url: string; title: string } | null,
  now: number,
): Ledger {
  return {
    ...ledger,
    [String(tab.id)]: {
      url: tab.url,
      createdAt: now,
      openedFromUrl: opener?.url ?? null,
      openedFromTitle: opener?.title ?? null,
      activations: 0,
    },
  };
}

export function ledgerOnActivated(ledger: Ledger, tabId: number, url: string | null): Ledger {
  const prev = ledger[String(tabId)];
  const entry: LedgerEntry = prev
    ? { ...prev, activations: prev.activations + 1 }
    : { url: url ?? "", createdAt: null, openedFromUrl: null, openedFromTitle: null, activations: 1 };
  if (url) entry.url = url;
  return { ...ledger, [String(tabId)]: entry };
}

export function ledgerOnUrl(ledger: Ledger, tabId: number, url: string): Ledger {
  const prev = ledger[String(tabId)];
  if (!prev || prev.url === url) return ledger;
  return { ...ledger, [String(tabId)]: { ...prev, url } };
}

export function ledgerOnRemoved(ledger: Ledger, tabId: number): Ledger {
  if (!(String(tabId) in ledger)) return ledger;
  const next = { ...ledger };
  delete next[String(tabId)];
  return next;
}

export function ledgerOnReplaced(ledger: Ledger, addedTabId: number, removedTabId: number): Ledger {
  const prev = ledger[String(removedTabId)];
  if (!prev) return ledger;
  const next = { ...ledger, [String(addedTabId)]: prev };
  delete next[String(removedTabId)];
  return next;
}

/**
 * After a browser restart tab ids change: re-attach entries from earlier
 * browser runs (`boot` differs from the current run's id) to restored tabs by
 * exact URL, each old entry used at most once in old-id order, and drop the
 * rest. Entries already written during this run are kept for tabs that match
 * no old entry.
 */
export function reattachLedger(ledger: Ledger, tabs: readonly { id: number; url: string }[], boot: string): Ledger {
  const pool = new Map<string, LedgerEntry[]>();
  const oldIds = Object.keys(ledger)
    .filter((id) => ledger[id]!.boot !== boot)
    .sort((a, b) => Number(a) - Number(b));
  for (const id of oldIds) {
    const e = ledger[id]!;
    const list = pool.get(e.url);
    if (list) list.push(e);
    else pool.set(e.url, [e]);
  }
  const next: Ledger = {};
  for (const tab of tabs) {
    const entry = pool.get(tab.url)?.shift();
    const key = String(tab.id);
    if (entry) next[key] = { ...entry, boot };
    else if (ledger[key]?.boot === boot) next[key] = ledger[key]!;
  }
  return next;
}
