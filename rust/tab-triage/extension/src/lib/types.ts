// Wire and storage types from docs/protocol.md.

export const COLORS = ["grey", "blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange"] as const;
export type Color = (typeof COLORS)[number];

export type Action =
  | { type: "close" }
  | { type: "bookmark"; folder: string; close?: boolean }
  | { type: "group"; groupId: number }
  | { type: "group"; title: string; color?: Color; windowId?: number }
  | { type: "ungroup" }
  | { type: "update_group"; groupId: number; title?: string; color?: Color; collapsed?: boolean }
  | { type: "move"; index: number; windowId?: number }
  | { type: "move_group"; groupId: number; index: number; windowId?: number };

export type ActionType = Action["type"];

export type BatchMode = "apply" | "propose";
export type BatchStatus = "applied" | "pending" | "accepted" | "rejected" | "expired" | "withdrawn" | "undone";
export const BATCH_STATUSES: readonly BatchStatus[] = [
  "applied",
  "pending",
  "accepted",
  "rejected",
  "expired",
  "withdrawn",
  "undone",
];
export type ExpiredReason = "new_session" | "browser_restart" | "timeout";
export type Actor = "user" | "agent";
export type Outcome = null | "done" | "skipped_gone" | "skipped_changed" | "skipped_unselected" | "error";

export interface GroupMeta {
  title: string;
  color: Color;
  collapsed: boolean;
}

/** Per-item undo data. Stored with the item, stripped from the wire format. */
export interface ItemUndo {
  windowId: number;
  index: number;
  groupId: number;
  group: GroupMeta | null;
  pinned?: boolean;
  url?: string;
  bookmarkId?: string;
}

export interface Item {
  tabId: number;
  url: string;
  title: string;
  favIconUrl: string | null;
  windowId: number;
  index: number;
  groupId: number;
  selected: boolean;
  outcome: Outcome;
  error: string | null;
  undo?: ItemUndo;
}

/** Batch-level undo data (not on the wire). */
export interface BatchUndo {
  createdFolderIds?: string[];
  createdGroupId?: number;
  prevGroup?: GroupMeta & { windowId: number; index: number };
  /** Whether the undo depends on tab/group ids and so dies with a browser restart. */
  idBound?: boolean;
}

export interface Batch {
  id: string;
  sessionId: string;
  mode: BatchMode;
  status: BatchStatus;
  rationale: string;
  action: Action;
  originalAction: Action | null;
  items: Item[];
  note: string | null;
  resolvedBy: Actor | null;
  createdAt: number;
  resolvedAt: number | null;
  undoneAt: number | null;
  undoable: boolean;
  expiredReason?: ExpiredReason;
  undo?: BatchUndo;
}

export type Counts = Record<BatchStatus, number>;

export interface SessionRecord {
  id: string;
  title: string;
  createdAt: number;
  endedAt: number | null;
  done: boolean;
  counts: Counts;
}

export interface SessionSummary {
  id: string;
  title: string;
  createdAt: number;
  endedAt: number | null;
  current: boolean;
  counts: Counts;
}

export interface Session extends SessionSummary {
  batches: Batch[];
  done: boolean;
}

export interface BatchInput {
  rationale: string;
  action: Action;
  tabs?: number[];
}

export interface Tab {
  id: number;
  windowId: number;
  index: number;
  groupId: number;
  url: string;
  title: string;
  pinned: boolean;
  active: boolean;
  audible: boolean;
  muted: boolean;
  discarded: boolean;
  frozen: boolean;
  incognito: boolean;
  status: string | null;
  lastAccessed: number | null;
  openerTabId: number | null;
  createdAt: number | null;
  createdAtSource: "ledger" | "history" | null;
  openedFromUrl: string | null;
  openedFromTitle: string | null;
  activations: number;
  firstVisit: number | null;
  visitCount: number | null;
  /** Paths of the bookmark folders that already hold this tab's URL (fragment ignored). */
  bookmarkedIn: string[];
  favIconUrl?: string | null;
}

export interface WindowInfo {
  id: number;
  focused: boolean;
  state: string | null;
  type: string | null;
  incognito: boolean;
  tabCount: number;
}

export interface GroupInfo {
  id: number;
  windowId: number;
  title: string;
  color: Color;
  collapsed: boolean;
  tabCount: number;
}

export interface Snapshot {
  capturedAt: number;
  /** Per-browser-run id; batch.submit's `expect` is checked against it. */
  browserRun: string;
  windows: WindowInfo[];
  groups: GroupInfo[];
  tabs: Tab[];
  duplicates: number[][];
  session: SessionSummary | null;
}

export interface LedgerEntry {
  url: string;
  createdAt: number | null;
  openedFromUrl: string | null;
  openedFromTitle: string | null;
  activations: number;
  /** Browser-run id the entry was last re-attached or created in. */
  boot?: string;
}
export type Ledger = Record<string, LedgerEntry>;

export interface InstanceRecord {
  instanceId: string;
  /** Slug the user chose; null until they name the instance. */
  name: string | null;
  /** What the extension detected about its own browser. */
  browser: string | null;
  /** From the daemon's last `welcome`. */
  daemonVersion: string | null;
}

/**
 * The link to the daemon. `daemon_not_running` is the normal idle state;
 * `not_paired`: pairing.json is missing or invalid; `auth_failed`: the daemon's
 * handshake proof did not match the pairing secret.
 */
export type ConnectionState = "connecting" | "connected" | "daemon_not_running" | "not_paired" | "auth_failed";
export interface ConnectionRecord {
  state: ConnectionState;
  lastError: string | null;
  since: number;
}

export type ErrorCode =
  | "unknown_method"
  | "invalid_params"
  | "not_found"
  | "not_loaded"
  | "stale"
  | "not_pending"
  | "unsupported"
  | "extension_disconnected"
  | "internal";

export class RpcError extends Error {
  constructor(
    public code: ErrorCode,
    message: string,
  ) {
    super(message);
  }
}

export interface BookmarkFolderNode {
  id: string;
  title: string;
  path: string;
  urlCount: number;
  children: BookmarkNode[];
}
export interface BookmarkUrlNode {
  id: string;
  title: string;
  url: string;
}
export type BookmarkNode = BookmarkFolderNode | BookmarkUrlNode;

/** Messages between the review page and the service worker. */
export interface RpcRequestMessage {
  type: "tab-triage-rpc";
  method: string;
  params?: unknown;
}
export type RpcResponseMessage =
  | { ok: true; result: unknown }
  | { ok: false; error: { code: ErrorCode; message: string } };
