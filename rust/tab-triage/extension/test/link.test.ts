import { describe, expect, test } from "vite-plus/test";
import { BACKOFF_MAX_MS, BACKOFF_MIN_MS, daemonError, linkUrl, nextBackoff, parseFrame } from "../src/lib/link";

test("backoff doubles from 1 s to a 30 s cap", () => {
  const seen = [BACKOFF_MIN_MS];
  for (let i = 0; i < 7; i++) seen.push(nextBackoff(seen.at(-1)!));
  expect(seen).toEqual([1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000]);
  expect(BACKOFF_MAX_MS).toBe(30_000);
});

test("linkUrl", () => {
  expect(linkUrl(47821)).toBe("ws://127.0.0.1:47821/link");
});

describe("parseFrame", () => {
  test("events", () => {
    expect(parseFrame('{"event":"ping"}')).toEqual({ kind: "event", event: "ping", msg: { event: "ping" } });
  });
  test("requests from the daemon have numeric ids; params default to {}", () => {
    expect(parseFrame('{"id":7,"method":"snapshot","params":{"a":1}}')).toEqual({
      kind: "request",
      id: 7,
      method: "snapshot",
      params: { a: 1 },
    });
    expect(parseFrame('{"id":8,"method":"session.list"}')).toEqual({
      kind: "request",
      id: 8,
      method: "session.list",
      params: {},
    });
    expect(parseFrame('{"id":"x1","method":"snapshot"}').kind).toBe("invalid");
  });
  test("responses to the extension's requests have string ids", () => {
    expect(parseFrame('{"id":"x1","result":{"name":"work","available":true}}')).toEqual({
      kind: "response",
      id: "x1",
      result: { name: "work", available: true },
    });
    expect(parseFrame('{"id":"x2","result":null}')).toEqual({ kind: "response", id: "x2", result: null });
    expect(parseFrame('{"id":"x3","error":{"code":"unknown_method","message":"no"}}')).toEqual({
      kind: "error",
      id: "x3",
      code: "unknown_method",
      message: "no",
    });
  });
  test("anything else is invalid", () => {
    for (const text of ["", "nope", "[]", "3", "{}", '{"id":1,"result":true}']) {
      expect(parseFrame(text).kind).toBe("invalid");
    }
  });
});

test("daemonError keeps known codes and the message", () => {
  const e = daemonError("invalid_params", "content is over 65536 bytes");
  expect([e.code, e.message]).toEqual(["invalid_params", "content is over 65536 bytes"]);
  expect(daemonError("disk_on_fire", "").code).toBe("internal");
  expect(daemonError("disk_on_fire", "").message).toBe("disk_on_fire");
});
