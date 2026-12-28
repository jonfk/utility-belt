// WebSocket link to the local tab-triage daemon: pairing, handshake, hello,
// request relay, and reconnecting while no daemon is listening.
import { constantTimeEqual, daemonProof, extensionProof, importSecret, isNonce, randomNonce } from "../lib/auth";
import { detectBrowser } from "../lib/browser";
import { BACKOFF_MIN_MS, daemonError, linkUrl, nextBackoff, parseFrame } from "../lib/link";
import { parsePairing, type Pairing } from "../lib/pairing";
import type { ConnectionState, ErrorCode } from "../lib/types";
import { RpcError } from "../lib/types";
import {
  getConnection,
  getInstance,
  getReloadMarker,
  markReopenReview,
  putConnection,
  putInstance,
  putReloadMarker,
  serialize,
} from "./store";
import { findReviewTab } from "./tabs";

/** The daemon closes a handshake that takes longer; so does the extension. */
const HANDSHAKE_TIMEOUT_MS = 10_000;
/** How long a request to the daemon (`name.check`, `prefs.*`) may take. */
const REQUEST_TIMEOUT_MS = 2_000;

type Dispatch = (method: string, params: unknown) => Promise<unknown>;

/**
 * `auth`: waiting for `auth.challenge`; `hello`: proved, `hello` sent, waiting
 * for `welcome`; `ready`: welcomed.
 */
type Phase = "opening" | "auth" | "hello" | "ready";

interface Link {
  ws: WebSocket;
  phase: Phase;
  key: CryptoKey;
  clientNonce: string;
  /** Set when the extension closes the socket itself, so onclose keeps that state. */
  closedFor: { state: ConnectionState; error: string } | null;
  handshakeTimer: ReturnType<typeof setTimeout> | null;
}

interface Pending {
  resolve: (v: unknown) => void;
  reject: (e: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

let link: Link | null = null;
/** True from the start of an attempt until it has a socket or has given up. */
let attempting = false;
let backoffMs = BACKOFF_MIN_MS;
let retryTimer: ReturnType<typeof setTimeout> | null = null;
let dispatch: Dispatch | null = null;
let nextRequestId = 1;
const pending = new Map<string, Pending>();

export function setDispatcher(fn: Dispatch): void {
  dispatch = fn;
}

/** Whether the daemon has welcomed this instance on the current socket. */
export function isConnected(): boolean {
  return link?.phase === "ready";
}

// -------------------------------------------------------------------- state

let lastWritten: string | null = null;
/**
 * Records the connection state for the review page. Writes only on a change,
 * also across worker restarts, so retrying against an absent daemon does not
 * touch storage every time.
 */
async function setState(next: ConnectionState, lastError: string | null): Promise<void> {
  const sig = `${next}|${lastError ?? ""}`;
  if (lastWritten === null) {
    const stored = await getConnection().catch(() => null);
    if (stored) lastWritten = `${stored.state}|${stored.lastError ?? ""}`;
  }
  if (sig === lastWritten) return;
  lastWritten = sig;
  await putConnection({ state: next, lastError, since: Date.now() });
}

// ------------------------------------------------------------------ sending

function post(l: Link, msg: unknown): void {
  if (l.ws.readyState !== WebSocket.OPEN) return;
  try {
    l.ws.send(JSON.stringify(msg));
  } catch (e) {
    console.warn("tab-triage: sending to the daemon failed", e);
  }
}

/** Sends an event to the daemon once the handshake is done; dropped otherwise (`hello` carries the state). */
export function sendEvent(msg: Record<string, unknown>): void {
  if (link && (link.phase === "hello" || link.phase === "ready")) post(link, msg);
}

/**
 * Sends a request to the daemon (string ids `x1`, `x2`, …). Rejects with an
 * RpcError: the daemon's own code when it answers with an error,
 * `extension_disconnected` when not connected or the link drops, `internal`
 * after 2 s without an answer.
 */
export function request(method: string, params: Record<string, unknown>): Promise<unknown> {
  const l = link;
  if (!l || l.phase !== "ready") {
    return Promise.reject(new RpcError("extension_disconnected", "not connected to the tab-triage daemon"));
  }
  const id = `x${nextRequestId++}`;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(new RpcError("internal", `the daemon did not answer ${method} in time`));
    }, REQUEST_TIMEOUT_MS);
    pending.set(id, { resolve, reject, timer });
    post(l, { id, method, params });
  });
}

function rejectPending(why: string): void {
  for (const [id, p] of pending) {
    clearTimeout(p.timer);
    p.reject(new RpcError("extension_disconnected", why));
    pending.delete(id);
  }
}

// --------------------------------------------------------------- connecting

/**
 * Connects if not connected or connecting. Called when the worker starts, from
 * the backoff timer and from the 30-second alarm (which also cuts a pending
 * backoff short).
 */
export function connect(): void {
  if (link || attempting) return;
  if (retryTimer) {
    clearTimeout(retryTimer);
    retryTimer = null;
  }
  attempting = true;
  void attempt()
    .catch((e) => {
      console.warn("tab-triage: connecting to the daemon failed", e);
      scheduleRetry();
    })
    .finally(() => {
      attempting = false;
    });
}

function scheduleRetry(): void {
  if (retryTimer || link) return;
  const delay = backoffMs;
  backoffMs = nextBackoff(backoffMs);
  retryTimer = setTimeout(() => {
    retryTimer = null;
    connect();
  }, delay);
}

async function readPairing(): Promise<{ pairing: Pairing } | { error: string }> {
  let res: Response;
  try {
    res = await fetch(chrome.runtime.getURL("pairing.json"), { cache: "no-store" });
  } catch {
    return { error: "pairing.json is missing" };
  }
  if (!res.ok) return { error: "pairing.json is missing" };
  let raw: unknown;
  try {
    raw = await res.json();
  } catch {
    return { error: "pairing.json is not valid JSON" };
  }
  const parsed = parsePairing(raw);
  return parsed.ok ? { pairing: parsed.pairing } : { error: parsed.reason };
}

async function attempt(): Promise<void> {
  const read = await readPairing();
  if ("error" in read) {
    await setState("not_paired", read.error);
    scheduleRetry();
    return;
  }
  const key = await importSecret(read.pairing.secret);
  const ws = new WebSocket(linkUrl(read.pairing.port));
  const l: Link = { ws, phase: "opening", key, clientNonce: randomNonce(), closedFor: null, handshakeTimer: null };
  link = l;
  ws.addEventListener("open", () => {
    l.phase = "auth";
    l.handshakeTimer = setTimeout(
      () => fail(l, "daemon_not_running", "the daemon did not finish the handshake in 10 s"),
      HANDSHAKE_TIMEOUT_MS,
    );
    post(l, { event: "auth.hello", nonce: l.clientNonce });
  });
  // A refused connection fires `error` and then `close`; `close` handles both.
  ws.addEventListener("close", (ev) => void onClose(l, ev));
  ws.addEventListener("message", (ev) => {
    if (typeof ev.data !== "string") {
      console.warn("tab-triage: ignoring a binary frame from the daemon");
      return;
    }
    void onMessage(l, ev.data).catch((e) => console.warn("tab-triage: handling a daemon message failed", e));
  });
}

/** Closes the link on purpose, recording why. */
function fail(l: Link, next: ConnectionState, error: string): void {
  if (l.closedFor) return;
  l.closedFor = { state: next, error };
  try {
    l.ws.close();
  } catch {
    // already closed
  }
}

async function onClose(l: Link, ev: CloseEvent): Promise<void> {
  if (l.handshakeTimer) clearTimeout(l.handshakeTimer);
  if (link === l) link = null;
  rejectPending("the connection to the daemon closed");
  if (l.closedFor) {
    if (l.closedFor.state === "auth_failed") console.warn(`tab-triage: ${l.closedFor.error}`);
    await setState(l.closedFor.state, l.closedFor.error);
  } else if (l.phase === "opening") {
    // Nothing listening (or the upgrade was refused): the normal idle state.
    await setState("daemon_not_running", null);
  } else if (l.phase === "ready") {
    // The daemon went away (exited, or a newer connection replaced this one).
    await setState("connecting", null);
  } else {
    const why = ev.reason ? `: ${ev.reason}` : "";
    await setState("daemon_not_running", `the daemon closed the connection during the handshake (${ev.code}${why})`);
  }
  scheduleRetry();
}

// ---------------------------------------------------------------- receiving

async function onMessage(l: Link, text: string): Promise<void> {
  if (link !== l) return;
  const frame = parseFrame(text);
  if (l.phase === "auth") {
    if (frame.kind !== "event" || frame.event !== "auth.challenge") {
      fail(l, "auth_failed", "the program on the daemon port did not answer the handshake");
      return;
    }
    await onChallenge(l, frame.msg);
    return;
  }
  switch (frame.kind) {
    case "invalid":
      console.warn(`tab-triage: ignoring a daemon message: ${frame.why}`);
      return;
    case "event":
      if (frame.event === "ping") post(l, { event: "pong" });
      else if (frame.event === "welcome") await onWelcome(l, frame.msg);
      return;
    case "response":
    case "error": {
      const p = pending.get(frame.id);
      if (!p) return;
      pending.delete(frame.id);
      clearTimeout(p.timer);
      if (frame.kind === "response") p.resolve(frame.result);
      else p.reject(daemonError(frame.code, frame.message));
      return;
    }
    case "request":
      await onRequest(l, frame.id, frame.method, frame.params);
      return;
  }
}

async function onChallenge(l: Link, msg: Record<string, unknown>): Promise<void> {
  const serverNonce = msg.nonce;
  const proof = msg.proof;
  if (!isNonce(serverNonce) || typeof proof !== "string") {
    fail(l, "auth_failed", "the daemon's handshake challenge is malformed");
    return;
  }
  const expected = await daemonProof(l.key, l.clientNonce, serverNonce);
  if (!constantTimeEqual(expected, proof.toLowerCase())) {
    fail(l, "auth_failed", "the daemon's proof does not match the pairing secret");
    return;
  }
  if (link !== l || l.phase !== "auth" || l.closedFor) return;
  post(l, { event: "auth.proof", proof: await extensionProof(l.key, l.clientNonce, serverNonce) });
  if (l.handshakeTimer) clearTimeout(l.handshakeTimer);
  l.handshakeTimer = null;
  l.phase = "hello";
  post(l, await helloMessage());
}

function currentBrowser(): string | null {
  const nav = navigator as Navigator & { brave?: unknown; userAgentData?: { brands?: { brand: string }[] } };
  return detectBrowser({ brave: nav.brave !== undefined, brands: nav.userAgentData?.brands });
}

async function helloMessage(): Promise<Record<string, unknown>> {
  const browser = currentBrowser();
  const inst = await serialize(async () => {
    const i = await getInstance();
    if (i.browser !== browser) {
      i.browser = browser;
      await putInstance(i);
    }
    return i;
  });
  return {
    event: "hello",
    instanceId: inst.instanceId,
    name: inst.name,
    extensionVersion: chrome.runtime.getManifest().version,
    browser,
  };
}

async function onWelcome(l: Link, w: Record<string, unknown>): Promise<void> {
  if (l.phase !== "hello" && l.phase !== "ready") return;
  l.phase = "ready";
  backoffMs = BACKOFF_MIN_MS;
  await setState("connected", null);
  const daemonVersion = typeof w.daemonVersion === "string" ? w.daemonVersion : null;
  await serialize(async () => {
    const inst = await getInstance();
    if (inst.daemonVersion !== daemonVersion) {
      inst.daemonVersion = daemonVersion;
      await putInstance(inst);
    }
  });
  if (w.reload === true) {
    const diskVersion = typeof w.diskVersion === "string" ? w.diskVersion : null;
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

async function onRequest(l: Link, id: number, method: string, params: unknown): Promise<void> {
  if (l.phase !== "ready" && l.phase !== "hello") return;
  if (!dispatch) {
    post(l, { id, error: { code: "internal", message: "dispatcher not ready" } });
    return;
  }
  try {
    const result = await dispatch(method, params);
    post(l, { id, result: result ?? null });
  } catch (e) {
    post(l, { id, error: toWireError(e) });
  }
}

export function toWireError(e: unknown): { code: ErrorCode; message: string } {
  if (e instanceof RpcError) return { code: e.code, message: e.message };
  return { code: "internal", message: e instanceof Error ? e.message : String(e) };
}
