// tab-triage service worker: daemon link, RPC dispatch, ledger, expiry, badge.
import { markBrowserRestart, retargetTabId } from "./lib/batches";
import {
  ledgerOnActivated,
  ledgerOnCreated,
  ledgerOnRemoved,
  ledgerOnReplaced,
  ledgerOnUrl,
  reattachLedger,
  tabUrl,
} from "./lib/snapshot";
import type { Ledger, RpcRequestMessage, RpcResponseMessage } from "./lib/types";
import { boot, bootId } from "./bg/boot";
import { connect, setDispatcher, toWireError } from "./bg/link";
import { dispatch, openReview, settleInterruptedRuns } from "./bg/rpc";
import {
  expirePending,
  getBatches,
  getInstance,
  getLedger,
  getSessions,
  KEYS,
  onAfterMutation,
  putBatches,
  putLedger,
  serialize,
  takeReopenReview,
} from "./bg/store";
import { checkWaiters } from "./bg/waiters";

const TICK_ALARM = "tab-triage-tick";
/**
 * Retries the daemon link every 30 s. It is what wakes a sleeping worker; the
 * backoff timers only run while the worker is alive anyway.
 */
const LINK_ALARM = "tab-triage-link";

// Exposed for debugging and smoke tests from the worker console.
(globalThis as Record<string, unknown>).tabTriage = { dispatch };

setDispatcher((method, params) => dispatch(method, params, "agent"));

// ------------------------------------------------------------------- badge

let badgeTimer: ReturnType<typeof setTimeout> | null = null;
function scheduleBadge(): void {
  if (badgeTimer) return;
  badgeTimer = setTimeout(() => {
    badgeTimer = null;
    void updateBadge();
  }, 50);
}
async function updateBadge(): Promise<void> {
  try {
    const sessions = await getSessions();
    const pending = sessions.reduce((n, s) => n + (s.counts?.pending ?? 0), 0);
    await chrome.action.setBadgeText({ text: pending > 0 ? String(pending) : "" });
    await chrome.action.setBadgeBackgroundColor({ color: "#1a73e8" });
    await chrome.action.setTitle({
      title: pending > 0 ? `tab-triage: ${pending} pending proposal${pending === 1 ? "" : "s"}` : "tab-triage review",
    });
  } catch (e) {
    console.warn("badge update failed", e);
  }
}

onAfterMutation(() => {
  void checkWaiters();
  scheduleBadge();
});
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && KEYS.sessions in changes) scheduleBadge();
});

// ---------------------------------------------------------------- ledger

function updateLedger(fn: (l: Ledger, boot: string) => Ledger | Promise<Ledger>): void {
  void serialize(async () => {
    const before = await getLedger();
    const after = await fn(before, await bootId());
    if (after !== before) await putLedger(after);
  }).catch((e) => console.warn("ledger update failed", e));
}

chrome.tabs.onCreated.addListener((tab) => {
  if (tab.id === undefined) return;
  const id = tab.id;
  const openerId = tab.openerTabId;
  updateLedger(async (l, boot) => {
    let opener: { url: string; title: string } | null = null;
    if (openerId !== undefined) {
      const o = await chrome.tabs.get(openerId).catch(() => null);
      if (o) opener = { url: tabUrl(o), title: o.title ?? "" };
      else {
        const e = l[String(openerId)];
        if (e) opener = { url: e.url, title: "" };
      }
    }
    const next = ledgerOnCreated(l, { id, url: tabUrl(tab) }, opener, Date.now());
    next[String(id)]!.boot = boot;
    return next;
  });
});
chrome.tabs.onActivated.addListener(({ tabId }) => {
  updateLedger(async (l, boot) => {
    const t = await chrome.tabs.get(tabId).catch(() => null);
    const next = ledgerOnActivated(l, tabId, t ? tabUrl(t) : null);
    next[String(tabId)]!.boot ??= boot;
    return next;
  });
});
chrome.tabs.onUpdated.addListener((tabId, info) => {
  if (info.url) {
    const url = info.url;
    updateLedger((l) => ledgerOnUrl(l, tabId, url));
  }
});
chrome.tabs.onRemoved.addListener((tabId) => updateLedger((l) => ledgerOnRemoved(l, tabId)));
chrome.tabs.onReplaced.addListener((added, removed) => {
  updateLedger((l) => ledgerOnReplaced(l, added, removed));
  // Pending proposals and undoable batches follow the tab to its new id.
  void serialize(async () => {
    const sessions = await getSessions();
    for (const s of sessions) {
      if (s.counts && s.counts.pending + s.counts.applied + s.counts.accepted === 0) continue;
      const res = retargetTabId(await getBatches(s.id), removed, added);
      if (res.changed) await putBatches(s.id, res.batches, sessions);
    }
  }).catch((e) => console.warn("batch tab-id update failed", e));
});

// ------------------------------------------------------------- lifecycle

let startupHandled = false;

/** Resolves once the tab count has been stable for ~1.5 s (max 15 s), so session restore has finished. */
async function tabsSettled(): Promise<void> {
  let last = -1;
  let stable = 0;
  for (let i = 0; i < 30 && stable < 3; i++) {
    const n = (await chrome.tabs.query({})).length;
    stable = n === last ? stable + 1 : 0;
    last = n;
    await new Promise((r) => setTimeout(r, 500));
  }
}

/**
 * Browser restart: expire pending proposals, drop id-bound undo, and re-attach
 * ledger entries to restored tabs by URL once session restore has settled.
 * Runs once per browser run, from onStartup or from restart detection.
 */
async function handleBrowserStartup(): Promise<void> {
  if (startupHandled) return;
  startupHandled = true;
  try {
    const flag = await chrome.storage.session.get("startupHandled");
    if (flag.startupHandled) return;
    await chrome.storage.session.set({ startupHandled: true });
  } catch {
    // storage.session unavailable: handle anyway
  }
  await serialize(async () => {
    await expirePending("browser_restart", Date.now());
    const sessions = await getSessions();
    for (const s of sessions) {
      if (!s.counts || s.counts.applied + s.counts.accepted === 0) continue;
      const res = markBrowserRestart(await getBatches(s.id));
      if (res.changed) await putBatches(s.id, res.batches, sessions);
    }
  });
  await tabsSettled();
  await serialize(async () => {
    const id = await bootId();
    const tabs = await chrome.tabs.query({});
    const ledger = await getLedger();
    await putLedger(
      reattachLedger(
        ledger,
        tabs.filter((t) => t.id !== undefined).map((t) => ({ id: t.id!, url: tabUrl(t) })),
        id,
      ),
    );
  });
}

/**
 * onStartup is not always delivered (e.g. extensions loaded with
 * --load-extension). In the first worker of a browser run, a ledger whose tab
 * ids are all gone means the browser restarted; if any id is still alive the
 * extension was merely reloaded or updated.
 */
async function detectRestart(): Promise<void> {
  const b = await boot();
  if (!b.fresh) return;
  const ledger = await getLedger();
  const oldIds = Object.entries(ledger)
    .filter(([, e]) => e.boot !== b.id)
    .map(([id]) => Number(id));
  if (oldIds.length === 0) return;
  const alive = new Set((await chrome.tabs.query({})).map((t) => t.id));
  if (oldIds.some((id) => alive.has(id))) return;
  await handleBrowserStartup();
}

function ensureAlarms(): void {
  void chrome.alarms.get(TICK_ALARM).then((a) => {
    if (!a) void chrome.alarms.create(TICK_ALARM, { periodInMinutes: 1 });
  });
  void chrome.alarms.get(LINK_ALARM).then((a) => {
    if (!a) void chrome.alarms.create(LINK_ALARM, { periodInMinutes: 0.5 });
  });
}

chrome.runtime.onStartup.addListener(() => {
  ensureAlarms();
  connect();
  void handleBrowserStartup().catch((e) => console.warn("startup handling failed", e));
});
chrome.runtime.onInstalled.addListener((details) => {
  ensureAlarms();
  connect();
  scheduleBadge();
  // A first install shows the review page, where the person names this profile.
  if (details.reason === "install") void openReview().catch((e) => console.warn("opening the review page failed", e));
});
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === LINK_ALARM) connect();
  else if (alarm.name === TICK_ALARM) void serialize(() => expirePending("timeout", Date.now()));
});

chrome.action.onClicked.addListener(() => void openReview());

// ------------------------------------------------- review page messages

chrome.runtime.onMessage.addListener((msg: unknown, sender, sendResponse) => {
  const m = msg as Partial<RpcRequestMessage> | null;
  if (!m || m.type !== "tab-triage-rpc" || typeof m.method !== "string") return false;
  if (sender.id !== chrome.runtime.id || !sender.url?.startsWith(chrome.runtime.getURL(""))) {
    sendResponse({ ok: false, error: { code: "internal", message: "rejected sender" } } satisfies RpcResponseMessage);
    return false;
  }
  dispatch(m.method, m.params ?? {}, "user").then(
    (result) => sendResponse({ ok: true, result } satisfies RpcResponseMessage),
    (e) => sendResponse({ ok: false, error: toWireError(e) } satisfies RpcResponseMessage),
  );
  return true;
});

// -------------------------------------------------------------- startup

/** After a self-reload (see link.ts) the review page that was open comes back. */
async function reopenReviewAfterReload(): Promise<void> {
  if (await takeReopenReview()) await openReview();
}

ensureAlarms();
void serialize(getInstance);
// Before any request: a run the last worker did not finish is settled first.
void settleInterruptedRuns().catch((e) => console.warn("settling interrupted runs failed", e));
void detectRestart().catch((e) => console.warn("restart detection failed", e));
void reopenReviewAfterReload().catch((e) => console.warn("reopening the review page failed", e));
connect();
scheduleBadge();
