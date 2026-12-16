import { describe, expect, test } from "vite-plus/test";
import {
  EXPIRY_MS,
  canUndo,
  countBatches,
  expireBatches,
  hasUndoableEffect,
  jsonEqual,
  markBrowserRestart,
  newBatch,
  parseAction,
  parseBatchInputs,
  parseResolution,
  resolveBatch,
  retargetTabId,
  sessionUndoFailure,
  toWireBatch,
  undoOrder,
  withdrawBatch,
} from "../src/lib/batches";
import { RpcError, type Batch, type Item } from "../src/lib/types";

const item = (tabId: number, extra: Partial<Item> = {}): Item => ({
  tabId,
  url: `https://example.com/${tabId}`,
  title: `t${tabId}`,
  favIconUrl: null,
  windowId: 1,
  index: tabId,
  groupId: -1,
  selected: true,
  outcome: null,
  error: null,
  ...extra,
});

const pending = (id: string, createdAt = 1000): Batch =>
  newBatch(
    id,
    "s1",
    "propose",
    { rationale: "r", action: { type: "close" }, tabs: [1, 2, 3] },
    [item(1), item(2), item(3)],
    createdAt,
  );

function code(fn: () => unknown): string | null {
  try {
    fn();
    return null;
  } catch (e) {
    return e instanceof RpcError ? e.code : "other";
  }
}

describe("parseAction", () => {
  test("accepts every action type and drops unknown fields", () => {
    expect(parseAction({ type: "close", extra: 1 })).toEqual({ type: "close" });
    expect(parseAction({ type: "bookmark", folder: "Other Bookmarks/JIRA", close: true })).toEqual({
      type: "bookmark",
      folder: "Other Bookmarks/JIRA",
      close: true,
    });
    expect(parseAction({ type: "group", groupId: 12 })).toEqual({ type: "group", groupId: 12 });
    expect(parseAction({ type: "group", title: "T", color: "blue", windowId: 2 })).toEqual({
      type: "group",
      title: "T",
      color: "blue",
      windowId: 2,
    });
    expect(parseAction({ type: "ungroup" })).toEqual({ type: "ungroup" });
    expect(parseAction({ type: "update_group", groupId: 1, collapsed: true })).toEqual({
      type: "update_group",
      groupId: 1,
      collapsed: true,
    });
    expect(parseAction({ type: "move", index: -1 })).toEqual({ type: "move", index: -1 });
    expect(parseAction({ type: "move_group", groupId: 3, index: 0, windowId: 4 })).toEqual({
      type: "move_group",
      groupId: 3,
      index: 0,
      windowId: 4,
    });
  });
  test("rejects malformed actions with invalid_params", () => {
    expect(code(() => parseAction({ type: "explode" }))).toBe("invalid_params");
    expect(code(() => parseAction({ type: "bookmark", folder: " / " }))).toBe("invalid_params");
    expect(code(() => parseAction({ type: "group", title: "x", color: "magenta" }))).toBe("invalid_params");
    expect(code(() => parseAction({ type: "group" }))).toBe("invalid_params");
    expect(code(() => parseAction({ type: "update_group", groupId: 1 }))).toBe("invalid_params");
    expect(code(() => parseAction({ type: "move", index: 1.5 }))).toBe("invalid_params");
    expect(code(() => parseAction(null))).toBe("invalid_params");
  });
});

describe("parseBatchInputs", () => {
  test("requires tabs for tab-level actions, not for group-level ones; dedupes ids", () => {
    expect(
      parseBatchInputs([
        { rationale: "a", action: { type: "close" }, tabs: [1, 1, 2] },
        { rationale: "b", action: { type: "move_group", groupId: 3, index: 0 } },
      ]),
    ).toEqual([
      { rationale: "a", action: { type: "close" }, tabs: [1, 2] },
      { rationale: "b", action: { type: "move_group", groupId: 3, index: 0 } },
    ]);
    expect(code(() => parseBatchInputs([{ rationale: "a", action: { type: "close" } }]))).toBe("invalid_params");
    expect(code(() => parseBatchInputs([{ rationale: "", action: { type: "close" }, tabs: [1] }]))).toBe(
      "invalid_params",
    );
    expect(code(() => parseBatchInputs([]))).toBe("invalid_params");
  });
});

describe("newBatch", () => {
  test("apply batches are applied by the agent, proposals pending", () => {
    const a = newBatch("b1", "s1", "apply", { rationale: "r", action: { type: "close" } }, [], 5);
    expect(a).toMatchObject({ status: "applied", resolvedBy: "agent", resolvedAt: 5, originalAction: null });
    const p = pending("b2");
    expect(p).toMatchObject({ status: "pending", resolvedBy: null, resolvedAt: null, undoable: false });
  });
});

describe("resolveBatch", () => {
  test("accept with excludes, note and edited action sets originalAction", () => {
    const r = parseResolution(
      {
        decision: "accept",
        excludeTabIds: [2],
        note: "  keep 2  ",
        action: { type: "bookmark", folder: "X", close: true },
      },
      "user",
      2000,
    );
    const b = resolveBatch(pending("b1"), r);
    expect(b.status).toBe("accepted");
    expect(b.resolvedBy).toBe("user");
    expect(b.resolvedAt).toBe(2000);
    expect(b.note).toBe("keep 2");
    expect(b.items.map((i) => i.selected)).toEqual([true, false, true]);
    expect(b.action).toEqual({ type: "bookmark", folder: "X", close: true });
    expect(b.originalAction).toEqual({ type: "close" });
  });
  test("an unchanged action leaves originalAction null", () => {
    const b = resolveBatch(
      pending("b1"),
      parseResolution({ decision: "accept", action: { type: "close" } }, "agent", 2),
    );
    expect(b.originalAction).toBeNull();
    expect(b.resolvedBy).toBe("agent");
  });
  test("reject records the note; does not mutate the input", () => {
    const before = pending("b1");
    const b = resolveBatch(before, parseResolution({ decision: "reject", note: "no" }, "user", 3));
    expect(b.status).toBe("rejected");
    expect(b.note).toBe("no");
    expect(before.status).toBe("pending");
  });
  test("resolving a non-pending batch is not_pending", () => {
    const b = resolveBatch(pending("b1"), parseResolution({ decision: "reject" }, "user", 3));
    expect(code(() => resolveBatch(b, parseResolution({ decision: "accept" }, "user", 4)))).toBe("not_pending");
    expect(code(() => withdrawBatch(b, "agent", 4))).toBe("not_pending");
  });
  test("a group proposal can be accepted as close or bookmark", () => {
    const proposal = (): Batch =>
      newBatch(
        "b1",
        "s1",
        "propose",
        { rationale: "r", action: { type: "group", title: "Reading", color: "blue" }, tabs: [1, 2] },
        [item(1), item(2)],
        1,
      );
    for (const action of [
      { type: "close" },
      { type: "bookmark", folder: "Other Bookmarks/Reading", close: true },
    ] as Batch["action"][]) {
      const b = resolveBatch(proposal(), parseResolution({ decision: "accept", action }, "user", 2));
      expect(b.status).toBe("accepted");
      expect(b.action).toEqual(action);
      expect(b.originalAction).toEqual({ type: "group", title: "Reading", color: "blue" });
      // Undo follows the executed action: close and bookmark undo survive a restart.
      const executed = { ...b, items: b.items.map((i) => ({ ...i, outcome: "done" as const })), undoable: true };
      expect(hasUndoableEffect(executed)).toBe(true);
      expect(markBrowserRestart([executed]).batches[0]!.undoable).toBe(true);
    }
    const asGroup = resolveBatch(
      pending("b2"),
      parseResolution({ decision: "accept", action: { type: "group", title: "Later" } }, "user", 2),
    );
    expect(asGroup.action).toEqual({ type: "group", title: "Later" });
    expect(asGroup.originalAction).toEqual({ type: "close" });
  });
  test("cannot switch between tab-level and group-level actions", () => {
    expect(
      code(() =>
        resolveBatch(
          pending("b1"),
          parseResolution({ decision: "accept", action: { type: "update_group", groupId: 1, title: "x" } }, "user", 1),
        ),
      ),
    ).toBe("invalid_params");
  });
  test("a group-level batch cannot exclude tabs: it acts on the whole group", () => {
    for (const action of [
      { type: "update_group", groupId: 7, collapsed: true },
      { type: "move_group", groupId: 7, index: 0 },
    ] as const) {
      const b = newBatch("b2", "s1", "propose", { rationale: "r", action }, [item(1), item(2)], 1000);
      for (const decision of ["accept", "reject"]) {
        let message = "";
        try {
          resolveBatch(b, parseResolution({ decision, excludeTabIds: [2] }, "agent", 1));
        } catch (e) {
          expect(e instanceof RpcError && e.code).toBe("invalid_params");
          message = (e as Error).message;
        }
        expect(message).toContain("acts on the whole group");
      }
      expect(resolveBatch(b, parseResolution({ decision: "accept", excludeTabIds: [] }, "agent", 1)).status).toBe(
        "accepted",
      );
    }
  });
  test("bad decision is invalid_params", () => {
    expect(code(() => parseResolution({ decision: "maybe" }, "user", 1))).toBe("invalid_params");
  });
});

describe("expiry", () => {
  test("timeout expires only batches older than 24 h", () => {
    const now = 1000 + EXPIRY_MS;
    const res = expireBatches([pending("b1", 1000), pending("b2", 2000)], "timeout", now);
    expect(res.changed).toBe(true);
    expect(res.batches.map((b) => b.status)).toEqual(["expired", "pending"]);
    expect(res.batches[0]).toMatchObject({ expiredReason: "timeout", resolvedAt: now, resolvedBy: null });
  });
  test("new_session expires every pending batch and nothing else", () => {
    const done = { ...pending("b2"), status: "accepted" as const };
    const res = expireBatches([pending("b1"), done], "new_session", 5);
    expect(res.batches.map((b) => b.status)).toEqual(["expired", "accepted"]);
    expect(res.batches[0]!.expiredReason).toBe("new_session");
  });
  test("no change reports changed=false", () => {
    expect(expireBatches([pending("b1", 1000)], "timeout", 2000).changed).toBe(false);
  });
});

describe("undo rules", () => {
  const applied = (action: Batch["action"]): Batch => ({
    ...newBatch("b1", "s1", "apply", { rationale: "r", action }, [item(1, { outcome: "done" })], 1),
    undoable: true,
  });
  test("restart keeps close and bookmark undoable, drops id-bound ones", () => {
    const res = markBrowserRestart([
      applied({ type: "close" }),
      applied({ type: "bookmark", folder: "x" }),
      applied({ type: "move", index: 0 }),
      applied({ type: "group", title: "g" }),
    ]);
    expect(res.batches.map((b) => b.undoable)).toEqual([true, true, false, false]);
    expect(res.changed).toBe(true);
  });
  test("canUndo needs applied/accepted and undoable", () => {
    expect(canUndo(applied({ type: "close" }))).toBe(true);
    expect(canUndo({ ...applied({ type: "close" }), status: "undone" })).toBe(false);
    expect(canUndo({ ...applied({ type: "close" }), undoable: false })).toBe(false);
  });
  test("hasUndoableEffect requires a done item (or a recorded group change)", () => {
    const b = applied({ type: "close" });
    expect(hasUndoableEffect(b)).toBe(true);
    expect(hasUndoableEffect({ ...b, items: [item(1, { outcome: "skipped_gone" })] })).toBe(false);
    const g = applied({ type: "update_group", groupId: 1, title: "x" });
    expect(hasUndoableEffect(g)).toBe(false);
    expect(
      hasUndoableEffect({
        ...g,
        undo: { prevGroup: { title: "", color: "blue", collapsed: false, windowId: 1, index: 0 } },
      }),
    ).toBe(true);
  });
  test("retargetTabId rewrites pending and undoable batches only", () => {
    const p = pending("b1");
    const live = { ...applied({ type: "close" }), id: "b2", items: [item(2, { outcome: "done" })] };
    const dead = { ...applied({ type: "move", index: 0 }), id: "b3", undoable: false, items: [item(2)] };
    const rejected = { ...pending("b4"), status: "rejected" as const };
    const res = retargetTabId([p, live, dead, rejected], 2, 20);
    expect(res.changed).toBe(true);
    expect(res.batches[0]!.items.map((i) => i.tabId)).toEqual([1, 20, 3]);
    expect(res.batches[1]!.items[0]).toMatchObject({ tabId: 20, outcome: "done" });
    expect(res.batches[2]).toBe(dead);
    expect(res.batches[3]).toBe(rejected);
    expect(p.items[1]!.tabId).toBe(2);
    expect(retargetTabId([p], 99, 100).changed).toBe(false);
  });
  test("undoOrder is newest executed first", () => {
    const a = { ...applied({ type: "close" }), id: "b1", resolvedAt: 10 };
    const b = { ...applied({ type: "close" }), id: "b2", resolvedAt: 30 };
    const c = { ...applied({ type: "close" }), id: "b3", resolvedAt: 20 };
    const d = { ...applied({ type: "close" }), id: "b4", resolvedAt: 40, status: "undone" as const };
    expect(undoOrder([a, b, c, d]).map((x) => x.id)).toEqual(["b2", "b3", "b1"]);
  });
  test("sessionUndoFailure counts the undone batches and names each failure", () => {
    expect(
      sessionUndoFailure(2, [
        { id: "b7", error: "group 12 no longer exists" },
        { id: "b5", error: "1 of 3 tabs could not be put back: no window 4" },
      ]),
    ).toBe(
      "undid 2 batches; 2 batches could not be undone: b7 (group 12 no longer exists); b5 (1 of 3 tabs could not be put back: no window 4)",
    );
    expect(sessionUndoFailure(1, [{ id: "b2", error: "e" }])).toBe(
      "undid 1 batch; 1 batch could not be undone: b2 (e)",
    );
  });
});

describe("wire format", () => {
  test("toWireBatch strips undo data", () => {
    const b: Batch = {
      ...pending("b1"),
      undo: { createdFolderIds: ["9"] },
      items: [item(1, { undo: { windowId: 1, index: 0, groupId: -1, group: null, url: "u" } })],
    };
    const w = toWireBatch(b);
    expect("undo" in w).toBe(false);
    expect("undo" in w.items[0]!).toBe(false);
    expect(b.undo).toBeDefined();
  });
  test("countBatches", () => {
    const counts = countBatches([pending("b1"), pending("b2"), { ...pending("b3"), status: "rejected" }]);
    expect(counts).toEqual({ applied: 0, pending: 2, accepted: 0, rejected: 1, expired: 0, withdrawn: 0, undone: 0 });
  });
  test("jsonEqual ignores key order and undefined", () => {
    expect(jsonEqual({ type: "group", title: "a", color: undefined }, { title: "a", type: "group" })).toBe(true);
    expect(jsonEqual({ type: "close" }, { type: "ungroup" })).toBe(false);
  });
});
