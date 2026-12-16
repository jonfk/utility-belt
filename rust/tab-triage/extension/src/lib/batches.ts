// Batch validation, state transitions and expiry rules. No browser APIs.
import {
  BATCH_STATUSES,
  COLORS,
  RpcError,
  type Action,
  type Actor,
  type Batch,
  type BatchInput,
  type BatchMode,
  type Color,
  type Counts,
  type ExpiredReason,
  type Item,
  type SessionRecord,
  type SessionSummary,
} from "./types";

export const EXPIRY_MS = 24 * 60 * 60 * 1000;

export function emptyCounts(): Counts {
  return { applied: 0, pending: 0, accepted: 0, rejected: 0, expired: 0, withdrawn: 0, undone: 0 };
}

export function countBatches(batches: readonly Batch[]): Counts {
  const counts = emptyCounts();
  for (const b of batches) counts[b.status]++;
  return counts;
}

export function summarize(record: SessionRecord, currentId: string | null): SessionSummary {
  return {
    id: record.id,
    title: record.title,
    createdAt: record.createdAt,
    endedAt: record.endedAt,
    current: record.id === currentId,
    counts: { ...record.counts },
  };
}

// ---------------------------------------------------------------- validation

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}
function bad(message: string): never {
  throw new RpcError("invalid_params", message);
}
function int(v: unknown, field: string): number {
  if (typeof v !== "number" || !Number.isInteger(v)) bad(`${field} must be an integer`);
  return v;
}
function optInt(v: unknown, field: string): number | undefined {
  return v === undefined || v === null ? undefined : int(v, field);
}
function color(v: unknown, field: string): Color | undefined {
  if (v === undefined || v === null) return undefined;
  if (typeof v !== "string" || !(COLORS as readonly string[]).includes(v)) {
    bad(`${field} must be one of ${COLORS.join(" ")}`);
  }
  return v as Color;
}

/** Parses an Action, dropping unknown fields. Throws invalid_params. */
export function parseAction(raw: unknown): Action {
  if (!isObject(raw)) bad("action must be an object");
  switch (raw.type) {
    case "close":
      return { type: "close" };
    case "bookmark": {
      if (typeof raw.folder !== "string" || raw.folder.split("/").every((s) => s.trim() === "")) {
        bad("bookmark action needs a non-empty folder path");
      }
      if (raw.close !== undefined && typeof raw.close !== "boolean") bad("close must be a boolean");
      return raw.close === undefined
        ? { type: "bookmark", folder: raw.folder }
        : { type: "bookmark", folder: raw.folder, close: raw.close };
    }
    case "group": {
      if (raw.groupId !== undefined && raw.groupId !== null) {
        if (raw.title !== undefined) bad("group action takes groupId or title, not both");
        return { type: "group", groupId: int(raw.groupId, "groupId") };
      }
      if (typeof raw.title !== "string") bad("group action needs groupId or title");
      const a: Action = { type: "group", title: raw.title };
      const c = color(raw.color, "color");
      if (c) a.color = c;
      const w = optInt(raw.windowId, "windowId");
      if (w !== undefined) a.windowId = w;
      return a;
    }
    case "ungroup":
      return { type: "ungroup" };
    case "update_group": {
      const a: Action = { type: "update_group", groupId: int(raw.groupId, "groupId") };
      if (raw.title !== undefined) {
        if (typeof raw.title !== "string") bad("title must be a string");
        a.title = raw.title;
      }
      const c = color(raw.color, "color");
      if (c) a.color = c;
      if (raw.collapsed !== undefined) {
        if (typeof raw.collapsed !== "boolean") bad("collapsed must be a boolean");
        a.collapsed = raw.collapsed;
      }
      if (a.title === undefined && a.color === undefined && a.collapsed === undefined) {
        bad("update_group needs at least one of title, color, collapsed");
      }
      return a;
    }
    case "move": {
      const a: Action = { type: "move", index: int(raw.index, "index") };
      const w = optInt(raw.windowId, "windowId");
      if (w !== undefined) a.windowId = w;
      return a;
    }
    case "move_group": {
      const a: Action = { type: "move_group", groupId: int(raw.groupId, "groupId"), index: int(raw.index, "index") };
      const w = optInt(raw.windowId, "windowId");
      if (w !== undefined) a.windowId = w;
      return a;
    }
    default:
      bad(`unknown action type ${JSON.stringify(raw.type)}`);
  }
}

/** Actions that target a group rather than a list of tabs. */
export function isGroupLevel(action: Action): action is Extract<Action, { type: "update_group" | "move_group" }> {
  return action.type === "update_group" || action.type === "move_group";
}

export function parseBatchInputs(raw: unknown): BatchInput[] {
  if (!Array.isArray(raw) || raw.length === 0) bad("batches must be a non-empty array");
  return raw.map((b, i) => {
    if (!isObject(b)) bad(`batches[${i}] must be an object`);
    if (typeof b.rationale !== "string" || b.rationale.trim() === "") bad(`batches[${i}].rationale is required`);
    const action = parseAction(b.action);
    if (isGroupLevel(action)) {
      return { rationale: b.rationale, action };
    }
    if (!Array.isArray(b.tabs) || b.tabs.length === 0) bad(`batches[${i}].tabs must be a non-empty array`);
    const tabs = b.tabs.map((t, j) => int(t, `batches[${i}].tabs[${j}]`));
    return { rationale: b.rationale, action, tabs: [...new Set(tabs)] };
  });
}

export function parseMode(raw: unknown): BatchMode {
  if (raw !== "apply" && raw !== "propose") bad(`mode must be "apply" or "propose"`);
  return raw;
}

export function parseStatus(raw: unknown): Batch["status"] | undefined {
  if (raw === undefined || raw === null) return undefined;
  if (typeof raw !== "string" || !(BATCH_STATUSES as readonly string[]).includes(raw)) {
    bad(`status must be one of ${BATCH_STATUSES.join(" ")}`);
  }
  return raw as Batch["status"];
}

/** Order-insensitive structural equality for plain JSON values. */
export function jsonEqual(a: unknown, b: unknown): boolean {
  return stableStringify(a) === stableStringify(b);
}
function stableStringify(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(stableStringify).join(",")}]`;
  if (isObject(v)) {
    const keys = Object.keys(v)
      .filter((k) => v[k] !== undefined)
      .sort();
    return `{${keys.map((k) => `${JSON.stringify(k)}:${stableStringify(v[k])}`).join(",")}}`;
  }
  return JSON.stringify(v);
}

// --------------------------------------------------------------- transitions

export function newBatch(
  id: string,
  sessionId: string,
  mode: BatchMode,
  input: BatchInput,
  items: Item[],
  now: number,
): Batch {
  return {
    id,
    sessionId,
    mode,
    status: mode === "apply" ? "applied" : "pending",
    rationale: input.rationale,
    action: input.action,
    originalAction: null,
    items,
    note: null,
    resolvedBy: mode === "apply" ? "agent" : null,
    createdAt: now,
    resolvedAt: mode === "apply" ? now : null,
    undoneAt: null,
    undoable: false,
  };
}

export function assertPending(batch: Batch): void {
  if (batch.status !== "pending") {
    throw new RpcError("not_pending", `batch ${batch.id} is ${batch.status}, not pending`);
  }
}

export interface Resolution {
  decision: "accept" | "reject";
  excludeTabIds?: number[];
  note?: string | null;
  action?: Action;
  actor: Actor;
  now: number;
}

export function parseResolution(params: Record<string, unknown>, actor: Actor, now: number): Resolution {
  if (params.decision !== "accept" && params.decision !== "reject") bad(`decision must be "accept" or "reject"`);
  const r: Resolution = { decision: params.decision, actor, now };
  if (params.excludeTabIds !== undefined && params.excludeTabIds !== null) {
    if (!Array.isArray(params.excludeTabIds)) bad("excludeTabIds must be an array");
    r.excludeTabIds = params.excludeTabIds.map((t, i) => int(t, `excludeTabIds[${i}]`));
  }
  if (params.note !== undefined && params.note !== null) {
    if (typeof params.note !== "string") bad("note must be a string");
    r.note = params.note;
  }
  if (params.action !== undefined && params.action !== null) r.action = parseAction(params.action);
  return r;
}

/**
 * Applies a resolution's bookkeeping to a pending batch: selection, note,
 * action replacement (setting originalAction), status, resolvedBy/At.
 * Execution of an accepted batch happens afterwards and fills item outcomes.
 */
export function resolveBatch(batch: Batch, r: Resolution): Batch {
  assertPending(batch);
  if (isGroupLevel(batch.action) && (r.excludeTabIds?.length ?? 0) > 0) {
    bad(
      `batch ${batch.id} is ${batch.action.type}, which acts on the whole group: it cannot exclude tabs; accept or reject it as a whole`,
    );
  }
  const next: Batch = structuredClone(batch);
  const excluded = new Set(r.excludeTabIds ?? []);
  for (const item of next.items) item.selected = !excluded.has(item.tabId);
  const note = r.note?.trim();
  next.note = note ? note : null;
  if (r.action && !jsonEqual(r.action, batch.action)) {
    if (isGroupLevel(r.action) !== isGroupLevel(batch.action)) {
      bad(`cannot change a ${batch.action.type} batch into ${r.action.type}`);
    }
    next.originalAction = batch.originalAction ?? batch.action;
    next.action = r.action;
  }
  next.status = r.decision === "accept" ? "accepted" : "rejected";
  next.resolvedBy = r.actor;
  next.resolvedAt = r.now;
  return next;
}

export function withdrawBatch(batch: Batch, actor: Actor, now: number): Batch {
  assertPending(batch);
  return { ...batch, status: "withdrawn", resolvedBy: actor, resolvedAt: now };
}

export function isTooOld(batch: Batch, now: number): boolean {
  return batch.createdAt + EXPIRY_MS <= now;
}

/**
 * Expires pending batches. With reason "timeout" only those older than 24 h;
 * otherwise every pending batch (optionally filtered by `only`).
 */
export function expireBatches(
  batches: readonly Batch[],
  reason: ExpiredReason,
  now: number,
  only?: (b: Batch) => boolean,
): { batches: Batch[]; changed: boolean } {
  let changed = false;
  const out = batches.map((b) => {
    if (b.status !== "pending") return b;
    if (reason === "timeout" && !isTooOld(b, now)) return b;
    if (only && !only(b)) return b;
    changed = true;
    return { ...b, status: "expired" as const, expiredReason: reason, resolvedAt: now, resolvedBy: null };
  });
  return { batches: out, changed };
}

/** Undo of close and bookmark survives a restart; the others depend on ids. */
export function survivesRestart(action: Action): boolean {
  return action.type === "close" || action.type === "bookmark";
}

export function markBrowserRestart(batches: readonly Batch[]): { batches: Batch[]; changed: boolean } {
  let changed = false;
  const out = batches.map((b) => {
    if (b.undoable && !survivesRestart(b.action)) {
      changed = true;
      return { ...b, undoable: false };
    }
    return b;
  });
  return { batches: out, changed };
}

export function canUndo(batch: Batch): boolean {
  return (batch.status === "applied" || batch.status === "accepted") && batch.undoable;
}

/**
 * The browser replaced tab `removed` with `added` (chrome.tabs.onReplaced):
 * items of pending and still-undoable batches follow it to the new id.
 */
export function retargetTabId(
  batches: readonly Batch[],
  removed: number,
  added: number,
): { batches: Batch[]; changed: boolean } {
  let changed = false;
  const out = batches.map((b) => {
    if (b.status !== "pending" && !canUndo(b)) return b;
    if (!b.items.some((i) => i.tabId === removed)) return b;
    changed = true;
    return { ...b, items: b.items.map((i) => (i.tabId === removed ? { ...i, tabId: added } : i)) };
  });
  return { batches: out, changed };
}

/** Whether an executed batch actually changed anything that can be reversed. */
export function hasUndoableEffect(batch: Batch): boolean {
  if (isGroupLevel(batch.action)) return batch.undo?.prevGroup !== undefined;
  return batch.items.some((i) => i.outcome === "done");
}

/** Newest-executed first, for session undo. */
export function undoOrder(batches: readonly Batch[]): Batch[] {
  const num = (id: string) => Number.parseInt(id.slice(1), 10) || 0;
  return batches
    .filter(canUndo)
    .slice()
    .sort((a, b) => (b.resolvedAt ?? b.createdAt) - (a.resolvedAt ?? a.createdAt) || num(b.id) - num(a.id));
}

/** The error of a session undo in which some batches failed: how many were undone, then each failure. */
export function sessionUndoFailure(undone: number, failed: readonly { id: string; error: string }[]): string {
  const batches = (n: number) => `${n} ${n === 1 ? "batch" : "batches"}`;
  const list = failed.map((f) => `${f.id} (${f.error})`).join("; ");
  return `undid ${batches(undone)}; ${batches(failed.length)} could not be undone: ${list}`;
}

/** Strips storage-only undo data. */
export function toWireBatch(batch: Batch): Batch {
  const { undo: _undo, ...rest } = batch;
  return { ...rest, items: batch.items.map(({ undo: _u, ...item }) => item) };
}

export function idNumber(id: string): number {
  return Number.parseInt(id.slice(1), 10) || 0;
}
