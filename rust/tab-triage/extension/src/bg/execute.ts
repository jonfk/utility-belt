// Executing and undoing batches against the live browser.
import { hasUndoableEffect, isGroupLevel } from "../lib/batches";
import { planFolderPath, type RawBookmarkNode } from "../lib/bookmarks";
import { tabUrl } from "../lib/snapshot";
import type { Action, Batch, Color, Item, ItemUndo } from "../lib/types";
import { RpcError } from "../lib/types";
import {
  discardWhenCommitted,
  errorMessage,
  groupCall,
  groupMeta,
  groupOrNull,
  groupStartIndex,
  regroupTab,
  requireGroups,
  tabOrNull,
  windowExists,
} from "./tabs";

/** Throws `unsupported` up front for actions this browser cannot run. */
export function checkSupported(action: Action): void {
  if (action.type === "group" || action.type === "ungroup" || isGroupLevel(action)) requireGroups();
}

/** Per-item re-check at execution time. Returns the live tab or null (outcome set). */
async function recheck(item: Item): Promise<chrome.tabs.Tab | null> {
  if (!item.selected) {
    item.outcome = "skipped_unselected";
    return null;
  }
  const tab = await tabOrNull(item.tabId);
  if (!tab) {
    item.outcome = "skipped_gone";
    return null;
  }
  if (tabUrl(tab) !== item.url) {
    item.outcome = "skipped_changed";
    return null;
  }
  return tab;
}

async function recordPlacement(item: Item, tab: chrome.tabs.Tab): Promise<void> {
  const groupId = tab.groupId ?? -1;
  item.undo = {
    windowId: tab.windowId,
    index: tab.index,
    groupId,
    group: await groupMeta(groupId),
    pinned: tab.pinned,
    url: tabUrl(tab),
  };
}

function fail(items: Item[], e: unknown): void {
  const msg = errorMessage(e);
  for (const item of items) {
    item.outcome = "error";
    item.error = msg;
  }
}

/** Runs `fn` on all items at once; on failure retries one by one to attribute errors. */
async function runEach(items: Item[], all: (ids: number[]) => Promise<unknown>): Promise<void> {
  if (items.length === 0) return;
  try {
    await all(items.map((i) => i.tabId));
    for (const i of items) i.outcome = "done";
  } catch {
    for (const i of items) {
      try {
        await all([i.tabId]);
        i.outcome = "done";
      } catch (e) {
        fail([i], e);
      }
    }
  }
}

async function liveItems(batch: Batch): Promise<{ item: Item; tab: chrome.tabs.Tab }[]> {
  const live: { item: Item; tab: chrome.tabs.Tab }[] = [];
  for (const item of batch.items) {
    item.outcome = null;
    item.error = null;
    const tab = await recheck(item);
    if (tab) live.push({ item, tab });
  }
  return live;
}

/**
 * Closes the items' tabs and returns the ones still open, with why.
 * `chrome.tabs.remove` can stop part-way through a list, so after a failure
 * each tab is retried alone, and a tab that is already gone counts as closed.
 */
async function removeTabs(items: Item[]): Promise<Map<Item, string>> {
  const notClosed = new Map<Item, string>();
  if (items.length === 0) return notClosed;
  try {
    await chrome.tabs.remove(items.map((i) => i.tabId));
  } catch {
    for (const item of items) {
      if (!(await tabOrNull(item.tabId))) continue;
      try {
        await chrome.tabs.remove(item.tabId);
      } catch (e) {
        notClosed.set(item, errorMessage(e));
      }
    }
  }
  return notClosed;
}

async function closeLive(live: { item: Item; tab: chrome.tabs.Tab }[], store: Store): Promise<void> {
  for (const { item, tab } of live) await recordPlacement(item, tab);
  await store();
  const notClosed = await removeTabs(live.map((l) => l.item));
  for (const { item } of live) {
    const why = notClosed.get(item);
    if (why === undefined) item.outcome = "done";
    else fail([item], why);
  }
}

/** A bookmarked tab that stayed open: undo removes its bookmark but must not reopen it. */
function keptOpen(item: Item, why: string): void {
  item.error = `bookmarked but not closed: ${why}`;
  if (item.undo) {
    delete item.undo.url;
    delete item.undo.pinned;
  }
}

async function bookmarkRoots(): Promise<RawBookmarkNode[]> {
  const tree = await chrome.bookmarks.getTree();
  return (tree[0]?.children ?? []) as RawBookmarkNode[];
}

/** Writes the batch, as it stands, to storage. */
export type Store = () => Promise<void>;

/**
 * Executes a batch whose status is already applied/accepted. Mutates and
 * returns it. Calls `store` just before closing tabs, once each tab's URL and
 * placement are on its item with no outcome yet, so a run cut short there
 * leaves a record that can be settled and undone (lib/settle.ts).
 */
export async function executeBatch(batch: Batch, store: Store): Promise<Batch> {
  const action = batch.action;
  checkSupported(action);
  batch.undo = {};

  if (isGroupLevel(action)) {
    await executeGroupLevel(batch, action);
    batch.undoable = hasUndoableEffect(batch);
    return batch;
  }

  const live = await liveItems(batch);
  switch (action.type) {
    case "close":
      await closeLive(live, store);
      break;

    case "bookmark": {
      if (live.length === 0) break;
      const plan = planFolderPath(await bookmarkRoots(), action.folder);
      let parentId = plan.parentId;
      const created: string[] = [];
      try {
        for (const title of plan.toCreate) {
          const node = await chrome.bookmarks.create({ parentId, title });
          created.push(node.id);
          parentId = node.id;
        }
      } catch (e) {
        fail(
          live.map((l) => l.item),
          e,
        );
        batch.undo.createdFolderIds = created;
        break;
      }
      batch.undo.createdFolderIds = created;
      const existing = new Set(
        (await chrome.bookmarks.getChildren(parentId)).filter((n) => n.url).map((n) => n.url as string),
      );
      const toClose: { item: Item; tab: chrome.tabs.Tab }[] = [];
      for (const l of live) {
        const url = tabUrl(l.tab);
        try {
          if (!existing.has(url)) {
            const node = await chrome.bookmarks.create({ parentId, title: l.tab.title || url, url });
            existing.add(url);
            l.item.undo = {
              windowId: l.tab.windowId,
              index: l.tab.index,
              groupId: -1,
              group: null,
              bookmarkId: node.id,
            };
          }
          l.item.outcome = "done";
          if (action.close) toClose.push(l);
        } catch (e) {
          fail([l.item], e);
        }
      }
      if (action.close && toClose.length > 0) {
        for (const { item, tab } of toClose) {
          const bookmarkId = item.undo?.bookmarkId;
          await recordPlacement(item, tab);
          if (bookmarkId && item.undo) item.undo.bookmarkId = bookmarkId;
          // Bookmarked, not yet closed: no outcome until the tab is closed.
          item.outcome = null;
        }
        await store();
        const notClosed = await removeTabs(toClose.map((l) => l.item));
        for (const { item } of toClose) item.outcome = "done";
        for (const [item, why] of notClosed) keptOpen(item, why);
      }
      break;
    }

    case "group": {
      const groupable: { item: Item; tab: chrome.tabs.Tab }[] = [];
      for (const l of live) {
        if (l.tab.pinned) fail([l.item], new Error("pinned tabs cannot be grouped"));
        else groupable.push(l);
      }
      if (groupable.length === 0) break;
      for (const { item, tab } of groupable) await recordPlacement(item, tab);
      const tabIds = groupable.map((l) => l.item.tabId) as [number, ...number[]];
      try {
        if ("groupId" in action) {
          if (!(await groupOrNull(action.groupId))) throw new Error(`group ${action.groupId} no longer exists`);
          await groupCall(() => chrome.tabs.group({ groupId: action.groupId, tabIds }));
        } else {
          let windowId = action.windowId ?? groupable[0]!.tab.windowId;
          if (!(await windowExists(windowId))) windowId = groupable[0]!.tab.windowId;
          const gid = await groupCall(() => chrome.tabs.group({ tabIds, createProperties: { windowId } }));
          batch.undo.createdGroupId = gid;
          const props: chrome.tabGroups.UpdateProperties = { title: action.title };
          if (action.color) props.color = action.color as chrome.tabGroups.UpdateProperties["color"];
          await chrome.tabGroups.update(gid, props);
        }
        for (const l of groupable) l.item.outcome = "done";
      } catch (e) {
        if (e instanceof RpcError) throw e;
        fail(
          groupable.map((l) => l.item),
          e,
        );
      }
      break;
    }

    case "ungroup": {
      for (const { item, tab } of live) await recordPlacement(item, tab);
      await runEach(
        live.map((l) => l.item),
        (ids) => groupCall(() => chrome.tabs.ungroup(ids as [number, ...number[]])),
      );
      break;
    }

    case "move": {
      for (const { item, tab } of live) await recordPlacement(item, tab);
      await runEach(
        live.map((l) => l.item),
        (ids) => {
          const props: chrome.tabs.MoveProperties = { index: action.index };
          if (action.windowId !== undefined) props.windowId = action.windowId;
          return chrome.tabs.move(ids, props);
        },
      );
      break;
    }
  }
  batch.undoable = hasUndoableEffect(batch);
  return batch;
}

async function executeGroupLevel(
  batch: Batch,
  action: Extract<Action, { type: "update_group" | "move_group" }>,
): Promise<void> {
  for (const item of batch.items) {
    item.outcome = null;
    item.error = null;
  }
  const g = await groupOrNull(action.groupId);
  if (!g) {
    for (const item of batch.items) item.outcome = "skipped_gone";
    return;
  }
  const prev = {
    title: g.title ?? "",
    color: g.color as Color,
    collapsed: g.collapsed,
    windowId: g.windowId,
    index: await groupStartIndex(g.id),
  };
  try {
    if (action.type === "update_group") {
      const props: chrome.tabGroups.UpdateProperties = {};
      if (action.title !== undefined) props.title = action.title;
      if (action.color !== undefined) props.color = action.color as chrome.tabGroups.UpdateProperties["color"];
      if (action.collapsed !== undefined) props.collapsed = action.collapsed;
      await groupCall(() => chrome.tabGroups.update(action.groupId, props));
    } else {
      const props: chrome.tabGroups.MoveProperties = { index: action.index };
      if (action.windowId !== undefined) props.windowId = action.windowId;
      await groupCall(() => chrome.tabGroups.move(action.groupId, props));
    }
    batch.undo = { ...batch.undo, prevGroup: prev };
    for (const item of batch.items) item.outcome = "done";
  } catch (e) {
    if (e instanceof RpcError) throw e;
    fail(batch.items, e);
  }
}

// --------------------------------------------------------------------- undo

async function fallbackWindowId(): Promise<number | undefined> {
  try {
    const w = await chrome.windows.getLastFocused({ windowTypes: ["normal"] });
    return w.id;
  } catch {
    return undefined;
  }
}

/** Recreates closed tabs inactive at their old place, regroups them, then discards them. */
async function reopenTabs(items: Item[]): Promise<void> {
  const toOpen = items
    .filter((i) => i.outcome === "done" && i.undo?.url)
    .sort((a, b) => a.undo!.windowId - b.undo!.windowId || a.undo!.index - b.undo!.index);
  const groupMap = new Map<number, number>();
  const windowOk = new Map<number, boolean>();
  for (const item of toOpen) {
    const u = item.undo!;
    if (!windowOk.has(u.windowId)) windowOk.set(u.windowId, await windowExists(u.windowId));
    const windowId = windowOk.get(u.windowId) ? u.windowId : await fallbackWindowId();
    const props: chrome.tabs.CreateProperties = { url: u.url!, active: false, pinned: !!u.pinned, index: u.index };
    if (windowId !== undefined) props.windowId = windowId;
    const tab = await chrome.tabs.create(props);
    if (tab.id === undefined) continue;
    try {
      if (u.groupId === -1) {
        // A tab created at an index inside a group joins that group; this one had none.
        const now = await tabOrNull(tab.id);
        if (now && (now.groupId ?? -1) !== -1) await chrome.tabs.ungroup(tab.id);
      } else {
        await regroupTab(tab.id, u.groupId, u.group, tab.windowId, groupMap);
      }
    } catch (e) {
      console.warn("regroup after reopen failed", e);
    }
    void discardWhenCommitted(tab.id);
  }
}

/** Puts tabs back into their previous group (or none) and at their previous index. */
async function restorePlacement(items: Item[]): Promise<void> {
  const toRestore = items
    .filter((i) => i.outcome === "done" && i.undo)
    .sort((a, b) => a.undo!.windowId - b.undo!.windowId || a.undo!.index - b.undo!.index);
  const groupMap = new Map<number, number>();
  const errors: string[] = [];
  for (const item of toRestore) {
    const u = item.undo!;
    const tab = await tabOrNull(item.tabId);
    if (!tab) continue;
    try {
      const props: chrome.tabs.MoveProperties = { index: u.index };
      if (tab.windowId !== u.windowId && (await windowExists(u.windowId))) props.windowId = u.windowId;
      const moved = await chrome.tabs.move(item.tabId, props);
      const windowId = (Array.isArray(moved) ? moved[0]?.windowId : moved?.windowId) ?? tab.windowId;
      const now = await tabOrNull(item.tabId);
      const current = now?.groupId ?? -1;
      if (u.groupId === -1) {
        if (current !== -1) await chrome.tabs.ungroup(item.tabId);
      } else if (!groupMap.has(u.groupId) && (await recreatedFor(current, u, windowId))) {
        // An earlier, partly failed undo already recreated the old group.
        groupMap.set(u.groupId, current);
      } else {
        await regroupTab(item.tabId, u.groupId, u.group, windowId, groupMap);
      }
      // Grouping may shift the tab; move it back to its index.
      await chrome.tabs.move(item.tabId, { index: u.index }).catch(() => undefined);
    } catch (e) {
      errors.push(errorMessage(e));
    }
  }
  // Any failure fails the undo, so the batch stays undoable and can be retried.
  if (errors.length > 0) {
    const n = toRestore.length;
    throw new Error(`${errors.length} of ${n} tab${n === 1 ? "" : "s"} could not be put back: ${errors[0]}`);
  }
}

/**
 * Whether group `current` stands in for the vanished group the tab was in:
 * same window and title. Lets a retried undo keep the group the first attempt
 * recreated instead of making another one.
 */
async function recreatedFor(current: number, u: ItemUndo, windowId: number): Promise<boolean> {
  if (current === -1 || current === u.groupId || !u.group) return false;
  if (await groupOrNull(u.groupId)) return false;
  const g = await groupOrNull(current);
  return !!g && g.windowId === windowId && (g.title ?? "") === u.group.title;
}

/** Reverses an applied/accepted batch. Caller checks undoability and sets status. */
export async function undoBatch(batch: Batch): Promise<void> {
  const action = batch.action;
  switch (action.type) {
    case "close":
      await reopenTabs(batch.items);
      return;
    case "bookmark": {
      for (const item of batch.items) {
        const id = item.undo?.bookmarkId;
        if (id) await chrome.bookmarks.remove(id).catch(() => undefined);
      }
      for (const folderId of [...(batch.undo?.createdFolderIds ?? [])].reverse()) {
        try {
          const kids = await chrome.bookmarks.getChildren(folderId);
          if (kids.length === 0) await chrome.bookmarks.remove(folderId);
        } catch {
          // already gone
        }
      }
      if (action.close) await reopenTabs(batch.items.filter((i) => i.undo?.url));
      return;
    }
    case "group":
    case "ungroup":
    case "move":
      requireGroupsIfNeeded(batch);
      await restorePlacement(batch.items);
      return;
    case "update_group": {
      const prev = batch.undo?.prevGroup;
      if (!prev) return;
      if (!(await groupOrNull(action.groupId))) throw new Error(`group ${action.groupId} no longer exists`);
      await groupCall(() =>
        chrome.tabGroups.update(action.groupId, {
          title: prev.title,
          color: prev.color as chrome.tabGroups.UpdateProperties["color"],
          collapsed: prev.collapsed,
        }),
      );
      return;
    }
    case "move_group": {
      const prev = batch.undo?.prevGroup;
      if (!prev) return;
      if (!(await groupOrNull(action.groupId))) throw new Error(`group ${action.groupId} no longer exists`);
      const props: chrome.tabGroups.MoveProperties = { index: prev.index };
      if (await windowExists(prev.windowId)) props.windowId = prev.windowId;
      await groupCall(() => chrome.tabGroups.move(action.groupId, props));
      return;
    }
  }
}

function requireGroupsIfNeeded(batch: Batch): void {
  if (batch.action.type !== "move") requireGroups();
}
