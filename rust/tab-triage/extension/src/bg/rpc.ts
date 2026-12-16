// One dispatcher for every protocol method, for both the agent (relayed by the
// daemon) and the user (review page). The actor decides `resolvedBy`.
import {
  assertPending,
  canUndo,
  isGroupLevel,
  newBatch,
  parseBatchInputs,
  parseMode,
  parseResolution,
  parseStatus,
  resolveBatch,
  sessionUndoFailure,
  summarize,
  toWireBatch,
  undoOrder,
  withdrawBatch,
} from "../lib/batches";
import { bookmarkFolderIndex, mapBookmarkTree, type RawBookmarkNode } from "../lib/bookmarks";
import { collapseBlankLines, isScriptableUrl, truncate } from "../lib/content";
import { parseExpect, staleMessage, type Expect } from "../lib/expect";
import { parsePrefsFile, parsePrefsSaved, prefsSetParams, type PrefsFile } from "../lib/prefs";
import { settleCutShort, wasCutShort } from "../lib/settle";
import { slugify } from "../lib/slug";
import { assembleSnapshot, tabUrl, type RawGroup } from "../lib/snapshot";
import type { Actor, Batch, BatchInput, Item, Session, SessionRecord, Snapshot } from "../lib/types";
import { RpcError } from "../lib/types";
import { bootId } from "./boot";
import { checkSupported, executeBatch, undoBatch, type Store } from "./execute";
import { historyFor } from "./history";
import { isConnected, request, sendEvent } from "./link";
import {
  currentOf,
  expirePending,
  findBatch,
  getBatches,
  getInstance,
  getLedger,
  getSessions,
  loadSession,
  newSessionRecord,
  nextId,
  putBatches,
  putInstance,
  putSessions,
  serialize,
} from "./store";
import {
  errorMessage,
  findReviewTab,
  groupOrNull,
  groupsSupported,
  REVIEW_PATH,
  tabOrNull,
  windowExists,
} from "./tabs";
import { addWaiter, readyReason } from "./waiters";

type Params = Record<string, unknown>;

function asParams(raw: unknown): Params {
  if (raw === undefined || raw === null) return {};
  if (typeof raw !== "object" || Array.isArray(raw)) throw new RpcError("invalid_params", "params must be an object");
  return raw as Params;
}

function optString(p: Params, key: string): string | undefined {
  const v = p[key];
  if (v === undefined || v === null) return undefined;
  if (typeof v !== "string") throw new RpcError("invalid_params", `${key} must be a string`);
  return v;
}

function wireSession(s: Session): Session {
  return { ...s, batches: s.batches.map(toWireBatch) };
}

export async function dispatch(method: string, rawParams: unknown, actor: Actor): Promise<unknown> {
  try {
    const p = asParams(rawParams);
    switch (method) {
      case "instance.rename":
        return await rename(p, actor);
      case "snapshot":
        return await snapshot();
      case "bookmarks":
        return await bookmarks(p);
      case "content":
        return await content(p);
      case "session.start":
        return await sessionStart(p);
      case "session.list":
        return await sessionList();
      case "session.show":
        return await sessionShow(p);
      case "session.undo":
        return await sessionUndo(p);
      case "session.done":
        // Extension-internal: the review page's Done button.
        if (actor !== "user") throw new RpcError("unknown_method", "session.done is only available to the review page");
        return await sessionDone(p);
      case "batch.submit":
        return await batchSubmit(p);
      case "batch.list":
        return await batchList(p);
      case "batch.resolve":
        return await batchResolve(p, actor);
      case "batch.withdraw":
        return await batchWithdraw(p, actor);
      case "batch.undo":
        return await batchUndo(p);
      case "wait":
        return await wait(p);
      case "review.open":
        return await openReview();
      case "prefs.get":
      case "prefs.set":
        // Extension-internal: the review page's Preferences panel, relayed to the daemon.
        if (actor !== "user") throw new RpcError("unknown_method", `${method} is only available to the review page`);
        return method === "prefs.get" ? await prefsGet() : await prefsSet(p);
      default:
        throw new RpcError("unknown_method", `unknown method ${method}`);
    }
  } catch (e) {
    if (e instanceof RpcError) throw e;
    throw new RpcError("internal", errorMessage(e));
  }
}

// ----------------------------------------------------------------- instance

/**
 * Names the instance. From the review page, a connected instance first asks
 * the daemon whether another connected instance has the name; a rename relayed
 * from the CLI was already checked by the daemon.
 */
async function rename(p: Params, actor: Actor) {
  const raw = optString(p, "name");
  const name = raw === undefined ? "" : slugify(raw);
  if (!name) throw new RpcError("invalid_params", "name must contain at least one letter or digit");
  if (actor === "user" && isConnected()) {
    const current = (await serialize(getInstance)).name;
    if (name !== current && !(await nameAvailable(name))) {
      throw new RpcError(
        "invalid_params",
        `Another connected browser profile is already named “${name}”. Choose a different name.`,
      );
    }
  }
  await serialize(async () => {
    const inst = await getInstance();
    inst.name = name;
    await putInstance(inst);
  });
  sendEvent({ event: "renamed", name });
  return { name };
}

/** Asks the daemon; a daemon that does not answer in time does not block naming. */
async function nameAvailable(name: string): Promise<boolean> {
  try {
    const res = (await request("name.check", { name })) as { available?: unknown } | null;
    return res?.available !== false;
  } catch (e) {
    console.warn("tab-triage: name.check failed; accepting the name", e);
    return true;
  }
}

// -------------------------------------------------------------- preferences

/**
 * The profile's preferences file lives with the daemon; an unnamed profile has
 * none. Checked here too so the page gets the same answer with no daemon.
 */
async function requireNamedAndConnected(): Promise<void> {
  if (!(await serialize(getInstance)).name) {
    throw new RpcError("invalid_params", "Name this profile first: preferences are kept per profile name.");
  }
  if (!isConnected()) throw new RpcError("extension_disconnected", "not connected to the tab-triage daemon");
}

async function prefsGet(): Promise<PrefsFile> {
  await requireNamedAndConnected();
  return parsePrefsFile(await request("prefs.get", {}));
}

async function prefsSet(p: Params): Promise<{ path: string }> {
  const params = prefsSetParams(p.content);
  await requireNamedAndConnected();
  return parsePrefsSaved(await request("prefs.set", params));
}

// ----------------------------------------------------------------- snapshot

/** Expires stale proposals (a read) and returns the current session summary. */
async function readCurrentSummary() {
  return serialize(async () => {
    await expirePending("timeout", Date.now());
    const sessions = await getSessions();
    const cur = currentOf(sessions);
    return cur ? summarize(cur, cur.id) : null;
  });
}

async function snapshot(): Promise<Snapshot> {
  const [windows, tabs, groups, ledger, session, browserRun, tree] = await Promise.all([
    chrome.windows.getAll({}),
    chrome.tabs.query({}),
    groupsSupported() ? chrome.tabGroups.query({}).catch(() => [] as chrome.tabGroups.TabGroup[]) : Promise.resolve([]),
    getLedger(),
    readCurrentSummary(),
    bootId(),
    chrome.bookmarks.getTree().catch(() => [] as chrome.bookmarks.BookmarkTreeNode[]),
  ]);
  // The extension's own pages (the review page) are not tabs to triage.
  const own = chrome.runtime.getURL("");
  const triageable = tabs.filter((t) => !tabUrl(t).startsWith(own));
  const history = await historyFor(triageable.map(tabUrl));
  return assembleSnapshot({
    now: Date.now(),
    browserRun,
    windows,
    groups: groups as RawGroup[],
    tabs: triageable,
    ledger,
    history,
    bookmarks: bookmarkFolderIndex((tree[0]?.children ?? []) as RawBookmarkNode[]),
    session,
  });
}

async function bookmarks(p: Params) {
  const foldersOnly = p.foldersOnly === true;
  const tree = await chrome.bookmarks.getTree();
  return mapBookmarkTree((tree[0]?.children ?? []) as RawBookmarkNode[], foldersOnly);
}

// ------------------------------------------------------------------ content

function waitForComplete(tabId: number, timeoutMs: number): Promise<void> {
  return new Promise((resolve, reject) => {
    let done = false;
    const finish = (err?: Error) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      chrome.tabs.onUpdated.removeListener(listener);
      chrome.tabs.onRemoved.removeListener(removed);
      if (err) reject(err);
      else resolve();
    };
    const listener = (id: number, info: chrome.tabs.OnUpdatedInfo) => {
      if (id === tabId && info.status === "complete") finish();
    };
    const removed = (id: number) => {
      if (id === tabId) finish(new RpcError("not_found", `tab ${tabId} was closed while loading`));
    };
    const timer = setTimeout(
      () => finish(new RpcError("not_loaded", `tab ${tabId} did not finish loading in 30 s`)),
      timeoutMs,
    );
    chrome.tabs.onUpdated.addListener(listener);
    chrome.tabs.onRemoved.addListener(removed);
    void chrome.tabs.get(tabId).then(
      (t) => {
        if (t.status === "complete" && !t.discarded) finish();
      },
      () => undefined,
    );
  });
}

async function content(p: Params) {
  const tabId = p.tabId;
  if (typeof tabId !== "number" || !Number.isInteger(tabId))
    throw new RpcError("invalid_params", "tabId must be an integer");
  let maxChars = 4000;
  if (p.maxChars !== undefined && p.maxChars !== null) {
    if (typeof p.maxChars !== "number" || p.maxChars < 0)
      throw new RpcError("invalid_params", "maxChars must be a non-negative number");
    maxChars = Math.floor(p.maxChars);
  }
  const load = p.load === true;
  let tab = await tabOrNull(tabId);
  if (!tab) throw new RpcError("not_found", `no tab ${tabId}`);
  const url = tabUrl(tab);
  if (!isScriptableUrl(url))
    throw new RpcError("unsupported", `the browser does not allow reading ${url || "this page"}`);
  let loaded = false;
  if (tab.discarded || tab.status === "unloaded") {
    if (!load) throw new RpcError("not_loaded", `tab ${tabId} is not loaded`);
    const done = waitForComplete(tabId, 30_000);
    // Swallow until awaited below so an early rejection is not reported as unhandled.
    done.catch(() => undefined);
    try {
      await chrome.tabs.reload(tabId);
    } catch {
      await chrome.tabs.update(tabId, { url });
    }
    await done;
    loaded = true;
    tab = (await tabOrNull(tabId)) ?? tab;
  }
  let text: string;
  try {
    const [res] = await chrome.scripting.executeScript({
      target: { tabId },
      func: () => document.body?.innerText ?? "",
    });
    text = typeof res?.result === "string" ? res.result : "";
  } catch (e) {
    const msg = errorMessage(e);
    if (/cannot (access|be scripted)|cannot script|extensions gallery|chrome:\/\//i.test(msg)) {
      throw new RpcError("unsupported", msg);
    }
    throw new RpcError("internal", msg);
  }
  const full = collapseBlankLines(text);
  const cut = truncate(full, maxChars);
  return {
    tabId,
    url: tabUrl(tab),
    title: tab.title ?? "",
    text: cut.text,
    totalChars: full.length,
    truncated: cut.truncated,
    loaded,
  };
}

// ----------------------------------------------------------------- sessions

async function sessionStart(p: Params): Promise<Session> {
  const title = optString(p, "title") ?? "";
  return serialize(async () => {
    const now = Date.now();
    await expirePending("new_session", now);
    const sessions = await getSessions();
    for (const s of sessions) if (s.endedAt === null) s.endedAt = now;
    const rec = newSessionRecord(await nextId("session"), title, now);
    sessions.push(rec);
    await putSessions(sessions);
    return loadSession(rec, rec.id);
  });
}

async function sessionList() {
  return serialize(async () => {
    await expirePending("timeout", Date.now());
    const sessions = await getSessions();
    const cur = currentOf(sessions);
    return sessions
      .slice()
      .reverse()
      .map((s) => summarize(s, cur?.id ?? null));
  });
}

function pickSession(sessions: SessionRecord[], sessionId: string | undefined): SessionRecord {
  const cur = currentOf(sessions);
  const rec = sessionId === undefined ? cur : sessions.find((s) => s.id === sessionId);
  if (!rec) throw new RpcError("not_found", sessionId ? `no session ${sessionId}` : "no current session");
  return rec;
}

async function sessionShow(p: Params): Promise<Session> {
  const sessionId = optString(p, "sessionId");
  return serialize(async () => {
    await expirePending("timeout", Date.now());
    const sessions = await getSessions();
    const rec = pickSession(sessions, sessionId);
    return wireSession(await loadSession(rec, currentOf(sessions)?.id ?? null));
  });
}

async function sessionDone(p: Params): Promise<Session> {
  const sessionId = optString(p, "sessionId");
  return serialize(async () => {
    const sessions = await getSessions();
    const rec = pickSession(sessions, sessionId);
    rec.done = true;
    await putSessions(sessions);
    return wireSession(await loadSession(rec, currentOf(sessions)?.id ?? null));
  });
}

async function sessionUndo(p: Params): Promise<Session> {
  const sessionId = optString(p, "sessionId");
  return serialize(async () => {
    const sessions = await getSessions();
    const rec = pickSession(sessions, sessionId);
    const batches = await getBatches(rec.id);
    const failed: { id: string; error: string }[] = [];
    let undone = 0;
    for (const target of undoOrder(batches)) {
      const idx = batches.findIndex((b) => b.id === target.id);
      try {
        await undoBatch(target);
        batches[idx] = markUndone(target);
        undone++;
      } catch (e) {
        failed.push({ id: target.id, error: errorMessage(e) });
      }
    }
    // The undone batches are stored; the failed ones stay undoable.
    await putBatches(rec.id, batches, sessions);
    if (failed.length > 0) throw new RpcError("internal", sessionUndoFailure(undone, failed));
    return wireSession(await loadSession(rec, currentOf(sessions)?.id ?? null));
  });
}

function markUndone(b: Batch): Batch {
  return { ...b, status: "undone", undoneAt: Date.now(), undoable: false };
}

// ------------------------------------------------------------------ batches

async function captureItems(input: BatchInput): Promise<Item[]> {
  const toItem = (t: chrome.tabs.Tab): Item => ({
    tabId: t.id!,
    url: tabUrl(t),
    title: t.title ?? "",
    favIconUrl: t.favIconUrl ? t.favIconUrl : null,
    windowId: t.windowId,
    index: t.index,
    groupId: t.groupId ?? -1,
    selected: true,
    outcome: null,
    error: null,
  });
  if (isGroupLevel(input.action)) {
    const tabs = await chrome.tabs.query({ groupId: input.action.groupId });
    return tabs.sort((a, b) => a.index - b.index).map(toItem);
  }
  const items: Item[] = [];
  for (const id of input.tabs ?? []) {
    const tab = await tabOrNull(id);
    if (!tab) throw new RpcError("not_found", `no tab ${id}`);
    items.push(toItem(tab));
  }
  return items;
}

/** Validates everything a batch names exists, before anything is executed. */
async function validateTargets(input: BatchInput): Promise<void> {
  const a = input.action;
  checkSupported(a);
  for (const id of input.tabs ?? []) {
    if (!(await tabOrNull(id))) throw new RpcError("not_found", `no tab ${id}`);
  }
  if ((a.type === "group" && "groupId" in a) || isGroupLevel(a)) {
    const gid = (a as { groupId: number }).groupId;
    if (!(await groupOrNull(gid))) throw new RpcError("not_found", `no group ${gid}`);
  }
  if ("windowId" in a && a.windowId !== undefined && !(await windowExists(a.windowId))) {
    throw new RpcError("not_found", `no window ${a.windowId}`);
  }
}

/** Fails with `stale` when the caller's view of the named tabs is out of date. */
async function checkExpect(expect: Expect | undefined, inputs: readonly BatchInput[]): Promise<void> {
  if (!expect) return;
  const current = new Map<number, string>();
  for (const id of inputs.flatMap((i) => i.tabs ?? [])) {
    if (current.has(id) || expect.urls?.[String(id)] === undefined) continue;
    const tab = await tabOrNull(id);
    if (!tab) throw new RpcError("not_found", `no tab ${id}`);
    current.set(id, tabUrl(tab));
  }
  const message = staleMessage(expect, await bootId(), current);
  if (message) throw new RpcError("stale", message);
}

async function batchSubmit(p: Params): Promise<Batch[]> {
  const mode = parseMode(p.mode);
  const inputs = parseBatchInputs(p.batches);
  const expect = parseExpect(p.expect);
  return serialize(async () => {
    const now = Date.now();
    await expirePending("timeout", now);
    for (const input of inputs) await validateTargets(input);
    await checkExpect(expect, inputs);
    const captured: Item[][] = [];
    for (const input of inputs) captured.push(await captureItems(input));

    const sessions = await getSessions();
    let rec = currentOf(sessions);
    if (!rec) {
      rec = newSessionRecord(await nextId("session"), "", now);
      sessions.push(rec);
    }
    const batches = await getBatches(rec.id);
    const store = () => putBatches(rec.id, batches, sessions);
    if (mode === "propose") rec.done = false;
    const out: Batch[] = [];
    for (const [i, input] of inputs.entries()) {
      const batch = newBatch(await nextId("batch"), rec.id, mode, input, captured[i]!, now);
      const at = batches.push(batch) - 1;
      out.push(batch);
      // If this run throws, the batches before it stay stored, and so does this
      // one, settled; the ones after it are never created.
      if (mode === "apply") await runStored(batch, store, (settled) => (batches[at] = settled));
    }
    await store();
    return out.map(toWireBatch);
  });
}

/** Every open tab's URL by id. */
async function openTabUrls(): Promise<Map<number, string>> {
  const tabs = await chrome.tabs.query({});
  return new Map(tabs.filter((t) => t.id !== undefined).map((t) => [t.id!, tabUrl(t)]));
}

/**
 * Stores a batch that is about to run, then runs it (it stores itself again
 * before closing tabs). A run that throws is settled from the tabs as they are
 * now, put in place with `replace`, and stored before the error goes on.
 */
async function runStored(batch: Batch, store: Store, replace: (settled: Batch) => void): Promise<void> {
  await store();
  try {
    await executeBatch(batch, store);
  } catch (e) {
    replace(settleCutShort(batch, await openTabUrls(), errorMessage(e)));
    await store();
    throw e;
  }
}

/**
 * At worker start: settles the current session's batches whose run was cut
 * short, because the browser or the service worker stopped mid-run. Runs only
 * happen in the current session (starting a session expires older proposals).
 */
export async function settleInterruptedRuns(): Promise<void> {
  await serialize(async () => {
    const sessions = await getSessions();
    const cur = currentOf(sessions);
    if (!cur || (cur.counts && cur.counts.applied + cur.counts.accepted === 0)) return;
    const batches = await getBatches(cur.id);
    if (!batches.some(wasCutShort)) return;
    const urls = await openTabUrls();
    const settled = batches.map((b) => (wasCutShort(b) ? settleCutShort(b, urls) : b));
    await putBatches(cur.id, settled, sessions);
  });
}

async function batchList(p: Params): Promise<Batch[]> {
  const sessionId = optString(p, "sessionId");
  const status = parseStatus(p.status);
  return serialize(async () => {
    await expirePending("timeout", Date.now());
    const sessions = await getSessions();
    const cur = currentOf(sessions);
    if (sessionId === undefined && !cur) return [];
    const rec = pickSession(sessions, sessionId);
    const batches = await getBatches(rec.id);
    return batches.filter((b) => !status || b.status === status).map(toWireBatch);
  });
}

async function batchResolve(p: Params, actor: Actor): Promise<Batch> {
  const batchId = optString(p, "batchId") ?? "";
  const resolution = parseResolution(p, actor, Date.now());
  return serialize(async () => {
    await expirePending("timeout", Date.now());
    const found = await findBatch(batchId);
    const current = found.batches[found.index]!;
    assertPending(current);
    const next = resolveBatch(current, resolution);
    if (next.status === "accepted") checkSupported(next.action);
    found.batches[found.index] = next;
    const store = () => putBatches(found.session.id, found.batches, found.sessions);
    if (next.status === "accepted") await runStored(next, store, (settled) => (found.batches[found.index] = settled));
    await store();
    return toWireBatch(next);
  });
}

async function batchWithdraw(p: Params, actor: Actor): Promise<Batch> {
  const batchId = optString(p, "batchId") ?? "";
  return serialize(async () => {
    await expirePending("timeout", Date.now());
    const found = await findBatch(batchId);
    const next = withdrawBatch(found.batches[found.index]!, actor, Date.now());
    found.batches[found.index] = next;
    await putBatches(found.session.id, found.batches, found.sessions);
    return toWireBatch(next);
  });
}

async function batchUndo(p: Params): Promise<Batch> {
  const batchId = optString(p, "batchId") ?? "";
  return serialize(async () => {
    const found = await findBatch(batchId);
    const batch = found.batches[found.index]!;
    if (!canUndo(batch)) {
      throw new RpcError(
        "invalid_params",
        batch.status === "applied" || batch.status === "accepted"
          ? `batch ${batch.id} can no longer be undone`
          : `batch ${batch.id} is ${batch.status}; only applied or accepted batches can be undone`,
      );
    }
    await undoBatch(batch);
    const next = markUndone(batch);
    found.batches[found.index] = next;
    await putBatches(found.session.id, found.batches, found.sessions);
    return toWireBatch(next);
  });
}

// --------------------------------------------------------------------- wait

async function wait(p: Params) {
  let timeoutMs = 600_000;
  if (p.timeoutMs !== undefined && p.timeoutMs !== null) {
    if (typeof p.timeoutMs !== "number" || p.timeoutMs < 0)
      throw new RpcError("invalid_params", "timeoutMs must be a non-negative number");
    timeoutMs = p.timeoutMs;
  }
  const session = await serialize(async () => {
    await expirePending("timeout", Date.now());
    const sessions = await getSessions();
    const cur = currentOf(sessions);
    return cur ? loadSession(cur, cur.id) : null;
  });
  if (!session) throw new RpcError("not_found", "no current session");
  const reason = readyReason(session);
  if (reason) return { reason, session: wireSession(session) };
  const res = await addWaiter(timeoutMs);
  if (!res) throw new RpcError("not_found", "no current session");
  return { reason: res.reason, session: wireSession(res.session) };
}

// ------------------------------------------------------------------- review

export async function openReview(): Promise<{ tabId: number }> {
  const url = chrome.runtime.getURL(REVIEW_PATH);
  const existing = await findReviewTab();
  if (existing?.id !== undefined) {
    await chrome.tabs.update(existing.id, { active: true });
    await chrome.windows.update(existing.windowId, { focused: true }).catch(() => undefined);
    return { tabId: existing.id };
  }
  const created = await chrome.tabs.create({ url, active: true });
  if (created.windowId !== undefined)
    await chrome.windows.update(created.windowId, { focused: true }).catch(() => undefined);
  return { tabId: created.id! };
}
