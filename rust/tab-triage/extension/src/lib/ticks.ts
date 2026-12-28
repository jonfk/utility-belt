// The review page's per-tab ticks on a pending card. No DOM.
//
// Unticked tabs are kept by their position in the batch, not by tab id: the
// browser can give a tab a new id (chrome.tabs.onReplaced), and the stored
// item then follows the new id while its position stays the same.
import type { Item } from "./types";

/** Positions of the items the batch has unselected: the card's starting ticks. */
export function untickedPositions(items: readonly Item[]): Set<number> {
  const out = new Set<number>();
  items.forEach((item, i) => {
    if (!item.selected) out.add(i);
  });
  return out;
}

/** The tab ids to send as `excludeTabIds`, read from the items as they are now. */
export function excludedTabIds(items: readonly Item[], unticked: ReadonlySet<number>): number[] {
  return items.filter((_, i) => unticked.has(i)).map((item) => item.tabId);
}

export function tickedCount(items: readonly Item[], unticked: ReadonlySet<number>): number {
  return items.filter((_, i) => !unticked.has(i)).length;
}
