// Settling a batch whose run was cut short. No browser APIs.
//
// A batch is stored before its run starts, and a close is stored again, with
// each tab's URL and placement, just before its tabs are closed. A run that
// finishes gives every item an outcome; one cut short (the browser or the
// service worker died, or the run threw) leaves items with none. Those are
// settled from what is true now.
import { hasUndoableEffect } from "./batches";
import type { Action, Batch, Item } from "./types";

export const INTERRUPTED = "interrupted: the browser or the extension stopped before this tab was handled";

/** Applied or accepted, with an item that never got an outcome. */
export function wasCutShort(batch: Batch): boolean {
  return (batch.status === "applied" || batch.status === "accepted") && batch.items.some((i) => i.outcome === null);
}

function closesTabs(action: Action): boolean {
  return action.type === "close" || (action.type === "bookmark" && action.close === true);
}

/** Whether the run had recorded this item's placement to close its tab. */
function wasClosing(batch: Batch, item: Item): boolean {
  return closesTabs(batch.action) && item.undo?.url !== undefined;
}

/**
 * Gives every item without an outcome one. `urlNow` maps each open tab's id
 * to its URL now; `reason` is the error for items the run did not get to.
 *
 * - An item the run was about to close: a tab that is gone, or whose id now
 *   holds another URL, was closed (`done`, so undo reopens it). One still open
 *   at its URL was not: a close gets `error`; a bookmark-and-close keeps `done`
 *   (it was bookmarked) with an error saying it was not closed, and undo does
 *   not reopen it.
 * - Any other selected item: `error` with `reason`.
 * - An unselected item: `skipped_unselected`.
 */
export function settleCutShort(batch: Batch, urlNow: ReadonlyMap<number, string>, reason = INTERRUPTED): Batch {
  const next: Batch = structuredClone(batch);
  for (const item of next.items) {
    if (item.outcome !== null) continue;
    if (!item.selected) {
      item.outcome = "skipped_unselected";
      continue;
    }
    if (wasClosing(next, item)) {
      const now = urlNow.get(item.tabId);
      if (now === undefined || now !== item.undo!.url) {
        item.outcome = "done";
      } else if (next.action.type === "bookmark") {
        item.outcome = "done";
        item.error = `bookmarked but not closed: ${reason}`;
        delete item.undo!.url;
        delete item.undo!.pinned;
      } else {
        item.outcome = "error";
        item.error = reason;
      }
      continue;
    }
    item.outcome = "error";
    item.error = reason;
  }
  next.undoable = hasUndoableEffect(next);
  return next;
}
