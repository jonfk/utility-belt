import { describe, expect, test } from "vite-plus/test";
import {
  assembleSnapshot,
  historyInfo,
  ledgerOnActivated,
  ledgerOnCreated,
  ledgerOnRemoved,
  ledgerOnReplaced,
  reattachLedger,
  type RawTab,
} from "../src/lib/snapshot";
import type { Ledger } from "../src/lib/types";

const raw = (id: number, url: string, extra: Partial<RawTab> = {}): RawTab => ({
  id,
  windowId: 1,
  index: id,
  url,
  title: `t${id}`,
  pinned: false,
  active: false,
  discarded: false,
  incognito: false,
  status: "complete",
  ...extra,
});

describe("assembleSnapshot", () => {
  test("merges ledger and history, counts, duplicates", () => {
    const ledger: Ledger = {
      "1": {
        url: "https://a.com/",
        createdAt: 500,
        openedFromUrl: "https://opener",
        openedFromTitle: "Opener",
        activations: 3,
      },
    };
    const history = new Map([
      ["https://a.com/", { firstVisit: 100, visitCount: 9 }],
      ["https://b.com/", { firstVisit: 200, visitCount: 2 }],
    ]);
    const snap = assembleSnapshot({
      now: 999,
      browserRun: "run-1",
      windows: [
        { id: 1, focused: true, state: "normal", type: "normal", incognito: false },
        { id: 2, focused: false, incognito: false },
      ],
      groups: [{ id: 12, windowId: 1, title: "G", color: "blue", collapsed: false }],
      tabs: [
        // Same page as tab 1 (a plain anchor) and the same title: a duplicate.
        raw(3, "https://a.com/#x", { groupId: 12, title: "t1" }),
        raw(1, "https://a.com/", { groupId: 12, openerTabId: 77, mutedInfo: { muted: true }, lastAccessed: 42 }),
        raw(2, "https://b.com/", { discarded: true, status: "unloaded" }),
      ],
      ledger,
      history,
      bookmarks: new Map([["https://a.com/", ["Other bookmarks/Reference", "Bookmarks bar"]]]),
      session: null,
    });
    // Both a.com tabs match (the plain anchor is ignored); b.com is not bookmarked.
    expect(snap.tabs.map((t) => [t.id, t.bookmarkedIn])).toEqual([
      [1, ["Other bookmarks/Reference", "Bookmarks bar"]],
      [2, []],
      [3, ["Other bookmarks/Reference", "Bookmarks bar"]],
    ]);
    expect(snap.capturedAt).toBe(999);
    expect(snap.browserRun).toBe("run-1");
    expect(snap.tabs.map((t) => t.id)).toEqual([1, 2, 3]);
    expect(snap.windows.map((w) => w.tabCount)).toEqual([3, 0]);
    expect(snap.windows[1]!.state).toBeNull();
    expect(snap.groups[0]!.tabCount).toBe(2);
    expect(snap.duplicates).toEqual([[1, 3]]);
    expect(snap.tabs[0]).toEqual({
      id: 1,
      windowId: 1,
      index: 1,
      groupId: 12,
      url: "https://a.com/",
      title: "t1",
      pinned: false,
      active: false,
      audible: false,
      muted: true,
      discarded: false,
      frozen: false,
      incognito: false,
      status: "complete",
      lastAccessed: 42,
      openerTabId: 77,
      createdAt: 500,
      createdAtSource: "ledger",
      openedFromUrl: "https://opener",
      openedFromTitle: "Opener",
      activations: 3,
      firstVisit: 100,
      visitCount: 9,
      bookmarkedIn: ["Other bookmarks/Reference", "Bookmarks bar"],
    });
    expect(snap.tabs[1]).toMatchObject({
      createdAt: 200,
      createdAtSource: "history",
      groupId: -1,
      activations: 0,
      openerTabId: null,
    });
    expect(snap.tabs[2]).toMatchObject({ createdAt: null, createdAtSource: null, firstVisit: null, visitCount: null });
  });
  test("pendingUrl is used when the url is not committed yet", () => {
    const snap = assembleSnapshot({
      now: 1,
      browserRun: "run-1",
      windows: [],
      groups: [],
      tabs: [raw(1, "", { pendingUrl: "https://p.com/" })],
      ledger: {},
      history: new Map(),
      bookmarks: new Map(),
      session: null,
    });
    expect(snap.tabs[0]!.url).toBe("https://p.com/");
  });
});

describe("historyInfo", () => {
  test("earliest visit and count", () => {
    expect(historyInfo([{ visitTime: 30.4 }, { visitTime: 10.6 }, {}])).toEqual({ firstVisit: 11, visitCount: 3 });
    expect(historyInfo([])).toEqual({ firstVisit: null, visitCount: 0 });
  });
});

describe("ledger", () => {
  test("created, activated, replaced, removed", () => {
    let l: Ledger = {};
    l = ledgerOnCreated(l, { id: 5, url: "https://x" }, { url: "https://o", title: "O" }, 100);
    expect(l["5"]).toEqual({
      url: "https://x",
      createdAt: 100,
      openedFromUrl: "https://o",
      openedFromTitle: "O",
      activations: 0,
    });
    l = ledgerOnActivated(l, 5, "https://y");
    l = ledgerOnActivated(l, 5, null);
    expect(l["5"]!.activations).toBe(2);
    expect(l["5"]!.url).toBe("https://y");
    l = ledgerOnActivated(l, 6, "https://z");
    expect(l["6"]).toEqual({
      url: "https://z",
      createdAt: null,
      openedFromUrl: null,
      openedFromTitle: null,
      activations: 1,
    });
    l = ledgerOnReplaced(l, 7, 5);
    expect(l["5"]).toBeUndefined();
    expect(l["7"]!.createdAt).toBe(100);
    l = ledgerOnRemoved(l, 7);
    expect(Object.keys(l)).toEqual(["6"]);
  });

  test("reattach after restart: by exact URL, each old entry once, rest dropped", () => {
    const old: Ledger = {
      "10": { url: "https://a", createdAt: 1, openedFromUrl: null, openedFromTitle: null, activations: 1, boot: "old" },
      "11": { url: "https://a", createdAt: 2, openedFromUrl: null, openedFromTitle: null, activations: 2, boot: "old" },
      "12": {
        url: "https://gone",
        createdAt: 3,
        openedFromUrl: null,
        openedFromTitle: null,
        activations: 0,
        boot: "old",
      },
      "13": { url: "https://b", createdAt: 4, openedFromUrl: null, openedFromTitle: null, activations: 0 },
      // Written during this run before onStartup was handled (restored tab 101).
      "101": {
        url: "https://a",
        createdAt: 999,
        openedFromUrl: null,
        openedFromTitle: null,
        activations: 0,
        boot: "now",
      },
      "104": {
        url: "https://new",
        createdAt: 998,
        openedFromUrl: null,
        openedFromTitle: null,
        activations: 0,
        boot: "now",
      },
    };
    const next = reattachLedger(
      old,
      [
        { id: 101, url: "https://a" },
        { id: 102, url: "https://a" },
        { id: 103, url: "https://a" },
        { id: 104, url: "https://new" },
        { id: 105, url: "https://b" },
      ],
      "now",
    );
    expect(Object.keys(next).sort()).toEqual(["101", "102", "104", "105"]);
    expect(next["101"]!.createdAt).toBe(1);
    expect(next["102"]!.createdAt).toBe(2);
    expect(next["104"]!.createdAt).toBe(998);
    expect(next["105"]).toMatchObject({ createdAt: 4, boot: "now" });
  });
});
