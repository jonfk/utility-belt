import { describe, expect, test } from "vite-plus/test";
import { STALE_LIST_MAX, parseExpect, staleMessage } from "../src/lib/expect";
import { RpcError } from "../src/lib/types";

function code(fn: () => unknown): string | null {
  try {
    fn();
    return null;
  } catch (e) {
    return e instanceof RpcError ? e.code : "other";
  }
}

describe("parseExpect", () => {
  test("absent is undefined; fields are optional", () => {
    expect(parseExpect(undefined)).toBeUndefined();
    expect(parseExpect(null)).toBeUndefined();
    expect(parseExpect({})).toEqual({});
    expect(parseExpect({ browserRun: "r1", urls: { "101": "https://a" } })).toEqual({
      browserRun: "r1",
      urls: { "101": "https://a" },
    });
  });
  test("malformed is invalid_params", () => {
    expect(code(() => parseExpect([]))).toBe("invalid_params");
    expect(code(() => parseExpect({ browserRun: 3 }))).toBe("invalid_params");
    expect(code(() => parseExpect({ urls: [] }))).toBe("invalid_params");
    expect(code(() => parseExpect({ urls: { "1": 2 } }))).toBe("invalid_params");
  });
});

describe("staleMessage", () => {
  const now = new Map([
    [101, "https://a.com/x#later"],
    [102, "https://b.com/"],
  ]);
  test("no expect, or everything as expected, is not stale", () => {
    expect(staleMessage(undefined, "r1", now)).toBeNull();
    expect(staleMessage({}, "r1", now)).toBeNull();
    expect(
      staleMessage(
        { browserRun: "r1", urls: { "101": "https://a.com/x#earlier", "102": "https://b.com/" } },
        "r1",
        now,
      ),
    ).toBeNull();
  });
  test("tabs without an expected url are not checked", () => {
    expect(staleMessage({ urls: { "999": "https://elsewhere/" } }, "r1", now)).toBeNull();
  });
  test("another browser run is stale: a browser restart or an extension reload", () => {
    expect(staleMessage({ browserRun: "r0", urls: {} }, "r1", now)).toBe(
      "the browser restarted or the extension was reloaded since the snapshot, so its tab ids may now name other tabs",
    );
  });
  test("a navigated tab is stale and listed", () => {
    const msg = staleMessage(
      { browserRun: "r1", urls: { "101": "https://a.com/x", "102": "https://c.com/" } },
      "r1",
      now,
    );
    expect(msg).toBe("1 tab changed since the snapshot:\n  tab 102: expected https://c.com/, now https://b.com/");
  });
  test("a hash-route navigation is stale; a plain anchor change is not", () => {
    const current = new Map([
      [1, "https://deploy.example.com/#/applications/beta"],
      [2, "https://docs.example.com/cli#install"],
    ]);
    const msg = staleMessage(
      {
        urls: {
          "1": "https://deploy.example.com/#/applications/alpha",
          "2": "https://docs.example.com/cli#usage",
        },
      },
      "r1",
      current,
    );
    expect(msg).toBe(
      "1 tab changed since the snapshot:\n  tab 1: expected https://deploy.example.com/#/applications/alpha, now https://deploy.example.com/#/applications/beta",
    );
  });
  test("the list is capped", () => {
    const n = STALE_LIST_MAX + 3;
    const current = new Map<number, string>();
    const urls: Record<string, string> = {};
    for (let i = 1; i <= n; i++) {
      current.set(i, `https://now/${i}`);
      urls[String(i)] = `https://then/${i}`;
    }
    const msg = staleMessage({ urls }, "r1", current)!;
    expect(msg.startsWith(`${n} tabs changed since the snapshot:`)).toBe(true);
    expect(msg.split("\n").filter((l) => l.startsWith("  tab ")).length).toBe(STALE_LIST_MAX);
    expect(msg.endsWith("… and 3 more")).toBe(true);
  });
});
