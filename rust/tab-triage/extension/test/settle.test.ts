import { describe, expect, test } from "vite-plus/test";
import { newBatch } from "../src/lib/batches";
import { INTERRUPTED, settleCutShort, wasCutShort } from "../src/lib/settle";
import type { Action, Batch, Item, ItemUndo } from "../src/lib/types";

const url = (id: number) => `https://example.com/page/${id}`;

const item = (tabId: number, extra: Partial<Item> = {}): Item => ({
  tabId,
  url: url(tabId),
  title: `Page ${tabId}`,
  favIconUrl: null,
  windowId: 1,
  index: tabId,
  groupId: -1,
  selected: true,
  outcome: null,
  error: null,
  ...extra,
});

/** Placement as the run records it before closing a tab. */
const placed = (tabId: number, extra: Partial<ItemUndo> = {}): ItemUndo => ({
  windowId: 1,
  index: tabId,
  groupId: -1,
  group: null,
  pinned: false,
  url: url(tabId),
  ...extra,
});

const applied = (action: Action, items: Item[]): Batch =>
  newBatch("b1", "s1", "apply", { rationale: "Finished reading", action }, items, 1000);

const open = (...ids: number[]) => new Map(ids.map((id) => [id, url(id)]));

describe("wasCutShort", () => {
  test("an applied or accepted batch with an item without an outcome", () => {
    const b = applied({ type: "close" }, [item(1, { outcome: "done" }), item(2)]);
    expect(wasCutShort(b)).toBe(true);
    expect(wasCutShort({ ...b, status: "accepted" })).toBe(true);
  });
  test("not a finished run, nor a batch that has not run", () => {
    expect(wasCutShort(applied({ type: "close" }, [item(1, { outcome: "done" })]))).toBe(false);
    for (const status of ["pending", "rejected", "expired", "withdrawn", "undone"] as const) {
      expect(wasCutShort({ ...applied({ type: "close" }, [item(1)]), status })).toBe(false);
    }
  });
});

describe("settleCutShort", () => {
  test("a close stopped before closing: gone tabs were closed, open ones were not", () => {
    const b = applied({ type: "close" }, [
      item(1, { undo: placed(1) }),
      item(2, { undo: placed(2) }),
      item(3, { undo: placed(3) }),
      item(4, { outcome: "skipped_gone" }),
    ]);
    // 1 is gone; 2 is still open at its URL; tab id 3 now holds another page.
    const now = new Map([
      [2, url(2)],
      [3, "https://example.org/other"],
    ]);
    const s = settleCutShort(b, now);
    expect(s.items.map((i) => i.outcome)).toEqual(["done", "error", "done", "skipped_gone"]);
    expect(s.items[1]!.error).toBe(INTERRUPTED);
    expect(s.items[0]!.undo?.url).toBe(url(1));
    expect(s.undoable).toBe(true);
    expect(b.items[0]!.outcome).toBeNull();
  });
  test("a close stored before its placements were recorded closed nothing", () => {
    const s = settleCutShort(applied({ type: "close" }, [item(1), item(2)]), open(1));
    expect(s.items.map((i) => [i.outcome, i.error])).toEqual([
      ["error", INTERRUPTED],
      ["error", INTERRUPTED],
    ]);
    expect(s.undoable).toBe(false);
  });
  test("bookmark and close: a tab left open stays bookmarked but is not reopened by undo", () => {
    const b = applied({ type: "bookmark", folder: "Other Bookmarks/Reading", close: true }, [
      item(1, { undo: placed(1, { bookmarkId: "51" }) }),
      item(2, { undo: placed(2, { bookmarkId: "52", pinned: true }) }),
      item(3, { outcome: "error", error: "bookmark failed" }),
    ]);
    const s = settleCutShort(b, open(2, 3));
    expect(s.items[0]).toMatchObject({ outcome: "done", error: null });
    expect(s.items[0]!.undo).toMatchObject({ bookmarkId: "51", url: url(1) });
    expect(s.items[1]).toMatchObject({ outcome: "done", error: `bookmarked but not closed: ${INTERRUPTED}` });
    expect(s.items[1]!.undo?.bookmarkId).toBe("52");
    expect(s.items[1]!.undo?.url).toBeUndefined();
    expect(s.items[1]!.undo?.pinned).toBeUndefined();
    expect(s.items[2]).toMatchObject({ outcome: "error", error: "bookmark failed" });
    expect(s.undoable).toBe(true);
  });
  test("non-destructive actions: unfinished items fail as interrupted, even with a placement", () => {
    for (const action of [
      { type: "group", title: "Reading" },
      { type: "ungroup" },
      { type: "move", index: 0 },
      { type: "bookmark", folder: "Other Bookmarks/Reading" },
      { type: "update_group", groupId: 7, collapsed: true },
    ] as Action[]) {
      const s = settleCutShort(applied(action, [item(1, { undo: placed(1) }), item(2)]), open());
      expect(s.items.map((i) => [i.outcome, i.error])).toEqual([
        ["error", INTERRUPTED],
        ["error", INTERRUPTED],
      ]);
      expect(s.undoable).toBe(false);
    }
  });
  test("unselected items are skipped; a given reason replaces the default", () => {
    const b = { ...applied({ type: "ungroup" }, [item(1), item(2, { selected: false })]), status: "accepted" as const };
    const s = settleCutShort(b, open(1, 2), "tab groups unsupported");
    expect(s.items.map((i) => [i.outcome, i.error])).toEqual([
      ["error", "tab groups unsupported"],
      ["skipped_unselected", null],
    ]);
    expect(wasCutShort(s)).toBe(false);
  });
});
