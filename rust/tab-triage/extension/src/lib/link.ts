// Pure parts of the daemon link: frame classification and reconnect backoff.
import { RpcError, type ErrorCode } from "./types";

export const BACKOFF_MIN_MS = 1_000;
export const BACKOFF_MAX_MS = 30_000;

/** The delay after `current`: doubling, capped. */
export function nextBackoff(current: number): number {
  return Math.min(Math.max(current, BACKOFF_MIN_MS) * 2, BACKOFF_MAX_MS);
}

export function linkUrl(port: number): string {
  return `ws://127.0.0.1:${port}/link`;
}

export type Frame =
  | { kind: "event"; event: string; msg: Record<string, unknown> }
  | { kind: "request"; id: number; method: string; params: unknown }
  | { kind: "response"; id: string; result: unknown }
  | { kind: "error"; id: string; code: string; message: string }
  | { kind: "invalid"; why: string };

/**
 * Classifies one text frame: an event has `event`, a request has `method`, a
 * response has `result` or `error`. Requests from the daemon have numeric ids;
 * responses to the extension's own requests have the string ids it chose.
 */
export function parseFrame(text: string): Frame {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return { kind: "invalid", why: "not JSON" };
  }
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return { kind: "invalid", why: "not an object" };
  const msg = raw as Record<string, unknown>;
  if (typeof msg.event === "string") return { kind: "event", event: msg.event, msg };
  if (typeof msg.method === "string") {
    if (typeof msg.id !== "number") return { kind: "invalid", why: "request id must be a number" };
    return { kind: "request", id: msg.id, method: msg.method, params: msg.params ?? {} };
  }
  if (typeof msg.id === "string") {
    if ("result" in msg) return { kind: "response", id: msg.id, result: msg.result };
    if (typeof msg.error === "object" && msg.error !== null) {
      const e = msg.error as Record<string, unknown>;
      return {
        kind: "error",
        id: msg.id,
        code: typeof e.code === "string" ? e.code : "internal",
        message: typeof e.message === "string" ? e.message : "",
      };
    }
  }
  return { kind: "invalid", why: "neither an event, a request nor a response" };
}

const ERROR_CODES: readonly ErrorCode[] = [
  "unknown_method",
  "invalid_params",
  "not_found",
  "not_loaded",
  "stale",
  "not_pending",
  "unsupported",
  "extension_disconnected",
  "internal",
];

/** The daemon's error answer to one of the extension's requests, keeping its code when it is a known one. */
export function daemonError(code: string, message: string): RpcError {
  const known = (ERROR_CODES as readonly string[]).includes(code) ? (code as ErrorCode) : "internal";
  return new RpcError(known, message || code);
}
