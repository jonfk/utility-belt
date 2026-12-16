// chrome.storage.local access, serialised through one promise queue.
import { countBatches, emptyCounts, expireBatches, summarize } from "../lib/batches";
import type {
  Batch,
  ConnectionRecord,
  ExpiredReason,
  InstanceRecord,
  Ledger,
  Session,
  SessionRecord,
} from "../lib/types";
import { RpcError } from "../lib/types";

export const KEYS = {
  instance: "instance",
  counters: "counters",
  sessions: "sessions",
  ledger: "ledger",
  connection: "connection",
  reload: "reloadedForDiskVersion",
  reopenReview: "reopenReviewAfterReload",
  batches: (sessionId: string) => `batches:${sessionId}`,
} as const;

// -------------------------------------------------------------------- queue

let chain: Promise<unknown> = Promise.resolve();
const afterHooks: (() => void)[] = [];

/** Runs `fn` after every previously queued mutation has finished. */
export function serialize<T>(fn: () => Promise<T>): Promise<T> {
  const run = chain.then(fn, fn);
  chain = run.then(
    () => runHooks(),
    () => runHooks(),
  );
  return run;
}

function runHooks(): void {
  for (const hook of afterHooks) {
    try {
      hook();
    } catch (e) {
      console.error("after-mutation hook failed", e);
    }
  }
}

/** Called after every serialised operation completes. */
export function onAfterMutation(hook: () => void): void {
  afterHooks.push(hook);
}

// ------------------------------------------------------------------ helpers

async function get<T>(key: string, fallback: T): Promise<T> {
  const got = await chrome.storage.local.get(key);
  return (got[key] as T | undefined) ?? fallback;
}
async function set(values: Record<string, unknown>): Promise<void> {
  await chrome.storage.local.set(values);
}

/** The stored instance, created on first use. Must run inside `serialize`. */
export async function getInstance(): Promise<InstanceRecord> {
  const stored = await get<Partial<InstanceRecord> | null>(KEYS.instance, null);
  const inst: InstanceRecord = {
    instanceId: typeof stored?.instanceId === "string" ? stored.instanceId : crypto.randomUUID(),
    name: typeof stored?.name === "string" && stored.name ? stored.name : null,
    browser: typeof stored?.browser === "string" ? stored.browser : null,
    daemonVersion: typeof stored?.daemonVersion === "string" ? stored.daemonVersion : null,
  };
  // Writes a new record, and rewrites one with fields from older versions.
  if (!stored || JSON.stringify(stored) !== JSON.stringify(inst)) await set({ [KEYS.instance]: inst });
  return inst;
}
export async function putInstance(inst: InstanceRecord): Promise<void> {
  await set({ [KEYS.instance]: inst });
}

export async function getConnection(): Promise<ConnectionRecord | null> {
  return get<ConnectionRecord | null>(KEYS.connection, null);
}
export async function putConnection(c: ConnectionRecord): Promise<void> {
  await set({ [KEYS.connection]: c });
}

export async function getReloadMarker(): Promise<{ has: boolean; value: string | null }> {
  const got = await chrome.storage.local.get(KEYS.reload);
  return { has: KEYS.reload in got, value: (got[KEYS.reload] as string | null) ?? null };
}
export async function putReloadMarker(value: string | null): Promise<void> {
  await set({ [KEYS.reload]: value });
}

/** Asks the next worker to open the review page (set just before a self-reload). */
export async function markReopenReview(): Promise<void> {
  await set({ [KEYS.reopenReview]: true });
}
/** Whether the review page should be reopened; clears the flag first so a failure cannot loop. */
export async function takeReopenReview(): Promise<boolean> {
  const got = await chrome.storage.local.get(KEYS.reopenReview);
  if (got[KEYS.reopenReview] !== true) return false;
  await chrome.storage.local.remove(KEYS.reopenReview);
  return true;
}

export async function getLedger(): Promise<Ledger> {
  return get<Ledger>(KEYS.ledger, {});
}
export async function putLedger(ledger: Ledger): Promise<void> {
  await set({ [KEYS.ledger]: ledger });
}

export async function nextId(kind: "session" | "batch"): Promise<string> {
  const counters = await get<{ session: number; batch: number }>(KEYS.counters, { session: 0, batch: 0 });
  counters[kind] += 1;
  await set({ [KEYS.counters]: counters });
  return `${kind === "session" ? "s" : "b"}${counters[kind]}`;
}

export async function getSessions(): Promise<SessionRecord[]> {
  return get<SessionRecord[]>(KEYS.sessions, []);
}
export async function putSessions(sessions: SessionRecord[]): Promise<void> {
  await set({ [KEYS.sessions]: sessions });
}
export function currentOf(sessions: readonly SessionRecord[]): SessionRecord | null {
  for (let i = sessions.length - 1; i >= 0; i--) if (sessions[i]!.endedAt === null) return sessions[i]!;
  return null;
}

export async function getBatches(sessionId: string): Promise<Batch[]> {
  return get<Batch[]>(KEYS.batches(sessionId), []);
}

/** Writes a session's batches and refreshes its counts in the session list. */
export async function putBatches(sessionId: string, batches: Batch[], sessions?: SessionRecord[]): Promise<void> {
  const list = sessions ?? (await getSessions());
  const rec = list.find((s) => s.id === sessionId);
  if (rec) rec.counts = countBatches(batches);
  await set({ [KEYS.batches(sessionId)]: batches, [KEYS.sessions]: list });
}

export function newSessionRecord(id: string, title: string, now: number): SessionRecord {
  return { id, title, createdAt: now, endedAt: null, done: false, counts: emptyCounts() };
}

export async function loadSession(rec: SessionRecord, currentId: string | null): Promise<Session> {
  const batches = await getBatches(rec.id);
  return { ...summarize(rec, currentId), batches, done: rec.done };
}

/** Finds a batch in any session, newest session first. */
export async function findBatch(
  batchId: string,
): Promise<{ sessions: SessionRecord[]; session: SessionRecord; batches: Batch[]; index: number }> {
  if (typeof batchId !== "string" || !/^b\d+$/.test(batchId)) {
    throw new RpcError("invalid_params", "batchId must look like b<n>");
  }
  const sessions = await getSessions();
  for (let i = sessions.length - 1; i >= 0; i--) {
    const session = sessions[i]!;
    if (session.counts && Object.values(session.counts).every((n) => n === 0)) continue;
    const batches = await getBatches(session.id);
    const index = batches.findIndex((b) => b.id === batchId);
    if (index !== -1) return { sessions, session, batches, index };
  }
  throw new RpcError("not_found", `no batch ${batchId}`);
}

/**
 * Expires pending batches across every session that has any. Must run inside
 * `serialize`. With "timeout" only batches older than 24 h are touched.
 */
export async function expirePending(reason: ExpiredReason, now: number): Promise<boolean> {
  const sessions = await getSessions();
  let any = false;
  for (const s of sessions) {
    if (!s.counts || s.counts.pending === 0) continue;
    const res = expireBatches(await getBatches(s.id), reason, now);
    if (res.changed) {
      any = true;
      s.counts = countBatches(res.batches);
      await set({ [KEYS.batches(s.id)]: res.batches });
    }
  }
  if (any) await putSessions(sessions);
  return any;
}
