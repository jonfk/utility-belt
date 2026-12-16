import { describe, expect, test } from "vite-plus/test";
import { choiceAction, choiceProblem, initialChoice, modeOf, type Choice } from "../src/lib/choice";
import type { Action } from "../src/lib/types";

const start = (a: Action): Choice => {
  const c = initialChoice(a);
  if (!c) throw new Error("no switch");
  return c;
};

describe("initialChoice", () => {
  test("only close, bookmark and group get a switch", () => {
    expect(modeOf({ type: "close" })).toBe("close");
    expect(modeOf({ type: "bookmark", folder: "F" })).toBe("bookmark");
    expect(modeOf({ type: "group", groupId: 3 })).toBe("group");
    expect(modeOf({ type: "group", title: "T" })).toBe("group");
    for (const a of [
      { type: "ungroup" },
      { type: "move", index: 0 },
      { type: "update_group", groupId: 1, title: "x" },
      { type: "move_group", groupId: 1, index: 0 },
    ] as Action[]) {
      expect(initialChoice(a)).toBeNull();
    }
  });
  test("an unchanged choice gives back the proposal itself", () => {
    for (const a of [
      { type: "close" },
      { type: "bookmark", folder: "Other Bookmarks/Read" },
      { type: "bookmark", folder: "Other Bookmarks/Read", close: false },
      { type: "bookmark", folder: "Other Bookmarks/Read", close: true },
      { type: "group", groupId: 7 },
      { type: "group", title: "Reading" },
      { type: "group", title: "Reading", color: "blue", windowId: 2 },
    ] as Action[]) {
      const c = start(a);
      expect(choiceAction(c)).toBe(a);
      // There and back again.
      c.mode = "close";
      c.mode = modeOf(a)!;
      expect(choiceAction(c)).toBe(a);
    }
  });
});

describe("switching modes", () => {
  test("close to bookmark starts with the close tick checked", () => {
    const c = start({ type: "close" });
    c.mode = "bookmark";
    c.folder = "Other Bookmarks/Later";
    expect(choiceAction(c)).toEqual({ type: "bookmark", folder: "Other Bookmarks/Later", close: true });
  });
  test("a bookmark proposal keeps the close value it was proposed with", () => {
    const c = start({ type: "bookmark", folder: "F" });
    expect(c.close).toBe(false);
    c.mode = "group";
    c.mode = "bookmark";
    expect(choiceAction(c)).toEqual({ type: "bookmark", folder: "F" });
  });
  test("each mode's values are remembered across switches", () => {
    const c = start({ type: "close" });
    c.mode = "bookmark";
    c.folder = "Other Bookmarks/Later";
    c.close = false;
    c.mode = "group";
    c.groupTitle = "Later";
    c.groupColor = "green";
    expect(choiceAction(c)).toEqual({ type: "group", title: "Later", color: "green" });
    c.mode = "bookmark";
    expect(choiceAction(c)).toEqual({ type: "bookmark", folder: "Other Bookmarks/Later", close: false });
    c.mode = "close";
    expect(choiceAction(c)).toEqual({ type: "close" });
    c.mode = "group";
    expect(choiceAction(c)).toEqual({ type: "group", title: "Later", color: "green" });
  });
  test("group to close or bookmark", () => {
    const c = start({ type: "group", title: "Reading", color: "blue" });
    c.mode = "close";
    expect(choiceAction(c)).toEqual({ type: "close" });
    c.mode = "bookmark";
    c.folder = "Bookmarks bar/Reading";
    expect(choiceAction(c)).toEqual({ type: "bookmark", folder: "Bookmarks bar/Reading", close: true });
  });
  test("group mode on an add-to-existing-group proposal means that group", () => {
    const proposed: Action = { type: "group", groupId: 12 };
    const c = start(proposed);
    c.mode = "bookmark";
    c.mode = "group";
    expect(choiceAction(c)).toBe(proposed);
    expect(choiceProblem(c)).toBeNull();
  });
  test("editing a proposed new group keeps its window", () => {
    const c = start({ type: "group", title: "A", windowId: 4 });
    c.groupTitle = "B";
    expect(choiceAction(c)).toEqual({ type: "group", title: "B", windowId: 4 });
  });
});

describe("choiceProblem", () => {
  test("bookmark needs a folder, a new group a name", () => {
    const c = start({ type: "close" });
    expect(choiceProblem(c)).toBeNull();
    c.mode = "bookmark";
    expect(choiceProblem(c)?.field).toBe("folder");
    c.folder = " / ";
    expect(choiceProblem(c)?.field).toBe("folder");
    c.folder = "Later";
    expect(choiceProblem(c)).toBeNull();
    c.mode = "group";
    expect(choiceProblem(c)?.field).toBe("group-title");
    c.groupTitle = "  ";
    expect(choiceProblem(c)?.field).toBe("group-title");
    c.groupTitle = "Later";
    expect(choiceProblem(c)).toBeNull();
  });
});
