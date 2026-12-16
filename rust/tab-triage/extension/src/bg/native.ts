// Native-messaging connection to the tab-triage host, with reconnect backoff.
import { slugify } from "../lib/slug";
import type { ConnectionState, ErrorCode } from "../lib/types";
import { RpcError } from "../lib/types";
import {
  getInstance,
  getReloadMarker,
  markReopenReview,
  putConnection,
  putInstance,
  putReloadMarker,
  serialize,
} from "./store";
import { findReviewTab } from "./tabs";

export const HOST_NAME = "ca.jonfk.tab_triage";
const BACKOFF_MIN_MS = 1_000;
const BACKOFF_MAX_MS = 60_000;

type Dispatch = (method: string, params: unknown) => Promise<unknown>;

let port: chrome.runtime.Port | null = null;
let backoffMs = BACKOFF_MIN_MS;
let retryTimer: ReturnType<typeof setTimeout> | null = null;
let hostMissing = false;
let dispatch: Dispatch | null = null;
let state: ConnectionState = "connecting";

export function setDispatcher(fn: Dispatch): void {
  dispatch = fn;
}

export function connectionState(): ConnectionState {
  return state;
}

let lastWritten: string | null = null;
async function setState(next: ConnectionState, lastError: string | null): Promise<void> {
  state = next;
  const sig = `${next}|${lastError ?? ""}`;
  if (sig === lastWritten) return;
  lastWritten = sig;
  await putConnection({ state: next, lastError, since: Date.now() });
}

async function profileEmail(): Promise<string | null> {
  try {
    if (typeof chrome.identity?.getProfileUserInfo !== "function") return null;
    const info = await chrome.identity.getProfileUserInfo({ accountStatus: "ANY" as chrome.identity.AccountStatus });
    return info?.email ? info.email : null;
  } catch {
    return null;
  }
}

function post(p: chrome.runtime.Port, msg: unknown): void {
  try {
    p.postMessage(msg);
  } catch (e) {
    console.warn("native postMessage failed", e);
  }
}

/** Sends an event to the host if connected. */
export function sendEvent(msg: Record<string, unknown>): void {
  if (port) post(port, msg);
}

/**
 * Connects if not connected. `fromAlarm` lets the minute tick retry even when
 * the host was found missing (which otherwise suppresses backoff retries).
 */
export function connect(fromAlarm = false): void {
  if (port) return;
  if (hostMissing && !fromAlarm) return;
  if (retryTimer) {
    clearTimeout(retryTimer);
    retryTimer = null;
  }
  let p: chrome.runtime.Port;
  try {
    p = chrome.runtime.connectNative(HOST_NAME);
  } catch (e) {
    void onDisconnected(e instanceof Error ? e.message : String(e));
    return;
  }
  port = p;
  if (state !== "connected") void setState(hostMissing ? "host_not_installed" : "connecting", null);
  p.onDisconnect.addListener(() => {
    const msg = chrome.runtime.lastError?.message ?? null;
    if (port === p) port = null;
    void onDisconnected(msg);
  });
  p.onMessage.addListener((msg: unknown) => void onMessage(p, msg));
  void sendHello(p);
}

async function sendHello(p: chrome.runtime.Port): Promise<void> {
  const inst = await serialize(getInstance);
  post(p, {
    event: "hello",
    instanceId: inst.instanceId,
    name: inst.name,
    extensionVersion: chrome.runtime.getManifest().version,
    email: await profileEmail(),
    userAgent: navigator.userAgent,
  });
}

function isHostMissing(msg: string | null): boolean {
  return !!msg && /native messaging host not found|not found/i.test(msg);
}

async function onDisconnected(msg: string | null): Promise<void> {
  port = null;
  if (isHostMissing(msg)) {
    // Retry quietly from the alarm tick only.
    hostMissing = true;
    backoffMs = BACKOFF_MIN_MS;
    await setState("host_not_installed", msg);
    return;
  }
  hostMissing = false;
  await setState("reconnecting", msg);
  const delay = backoffMs;
  backoffMs = Math.min(backoffMs * 2, BACKOFF_MAX_MS);
  if (retryTimer) clearTimeout(retryTimer);
  retryTimer = setTimeout(() => {
    retryTimer = null;
    connect();
  }, delay);
}

interface Welcome {
  event: "welcome";
  hostVersion?: string;
  browser?: string;
  profileName?: string | null;
  profileCandidates?: string[];
  /** profileName's slug, made unique among connected instances by the host. */
  suggestedName?: string | null;
  reload?: boolean;
  diskVersion?: string | null;
}

async function onWelcome(w: Welcome): Promise<void> {
  hostMissing = false;
  backoffMs = BACKOFF_MIN_MS;
  await setState("connected", null);
  const renamedTo = await serialize(async () => {
    const inst = await getInstance();
    inst.browser = w.browser ?? null;
    inst.profileName = w.profileName ?? null;
    inst.profileCandidates = Array.isArray(w.profileCandidates) ? w.profileCandidates.map(String) : [];
    inst.hostVersion = w.hostVersion ?? null;
    let renamed: string | null = null;
    if (!inst.name) {
      const suggested = typeof w.suggestedName === "string" ? w.suggestedName : inst.profileName;
      const slug = suggested ? slugify(suggested) : "";
      if (slug) {
        inst.name = slug;
        renamed = slug;
      }
    }
    await putInstance(inst);
    return renamed;
  });
  if (renamedTo) sendEvent({ event: "renamed", name: renamedTo });
  if (w.reload === true) {
    const diskVersion = w.diskVersion ?? null;
    const marker = await getReloadMarker();
    if (!(marker.has && marker.value === diskVersion)) {
      await putReloadMarker(diskVersion);
      // Reloading closes the review page; the next worker reopens it.
      if (await findReviewTab().catch(() => null)) {
        await markReopenReview().catch((e) => console.warn("could not remember the open review page", e));
      }
      chrome.runtime.reload();
    }
  }
}

async function onMessage(p: chrome.runtime.Port, raw: unknown): Promise<void> {
  if (typeof raw !== "object" || raw === null) return;
  const msg = raw as Record<string, unknown>;
  if (msg.event === "welcome") {
    await onWelcome(msg as unknown as Welcome);
    return;
  }
  if (typeof msg.event === "string") return;
  if (typeof msg.method !== "string" || !("id" in msg)) return;
  const id = msg.id;
  if (!dispatch) {
    post(p, { id, error: { code: "internal", message: "dispatcher not ready" } });
    return;
  }
  try {
    const result = await dispatch(msg.method, msg.params ?? {});
    post(p, { id, result: result ?? null });
  } catch (e) {
    post(p, { id, error: toWireError(e) });
  }
}

export function toWireError(e: unknown): { code: ErrorCode; message: string } {
  if (e instanceof RpcError) return { code: e.code, message: e.message };
  return { code: "internal", message: e instanceof Error ? e.message : String(e) };
}
