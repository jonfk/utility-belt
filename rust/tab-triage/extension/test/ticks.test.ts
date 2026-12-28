import { describe, expect, test } from "vite-plus/test";
import { newBatch, retargetTabId } from "../src/lib/batches";
import { excludedTabIds, tickedCount, untickedPositions } from "../src/lib/ticks";
import type { Item } from "../src/lib/types";

const item = (tabId: number, selected = true): Item => ({
  tabId,
  url: `https://example.com/page/${tabId}`,
  title: `Page ${tabId}`,
  favIconUrl: null,
  windowId: 1,
  index: tabId,
  groupId: -1,
  selected,
  outcome: null,
  error: null,
});

describe("ticks", () => {
  test("start from the batch's unselected items, by position", () => {
    const items = [item(11), item(12, false), item(13)];
    const unticked = untickedPositions(items);
    expect([...unticked]).toEqual([1]);
    expect(tickedCount(items, unticked)).toBe(2);
    expect(excludedTabIds(items, unticked)).toEqual([12]);
  });
  test("an unticked tab stays unticked when the browser replaces its id", () => {
    const b = newBatch(
      "b1",
      "s1",
      "propose",
      { rationale: "Old reading", action: { type: "close" }, tabs: [11, 12, 13] },
      [item(11), item(12), item(13)],
      1000,
    );
    const unticked = untickedPositions(b.items);
    unticked.add(1);
    const replaced = retargetTabId([b], 12, 99).batches[0]!;
    expect(tickedCount(replaced.items, unticked)).toBe(2);
    expect(excludedTabIds(replaced.items, unticked)).toEqual([99]);
  });
});
