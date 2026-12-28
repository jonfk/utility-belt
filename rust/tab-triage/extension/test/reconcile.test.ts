import { describe, expect, test } from "vite-plus/test";
import { reconcile, stayingNodes } from "../src/lib/reconcile";

/** A parent over an array that records which nodes were inserted (moved or new) and removed. */
function parent(initial: string[]) {
  const children = [...initial];
  const inserted: string[] = [];
  const removed: string[] = [];
  const ops = {
    insertBefore(node: string, ref: string | null) {
      const at = children.indexOf(node);
      if (at !== -1) children.splice(at, 1);
      const to = ref === null ? children.length : children.indexOf(ref);
      if (to === -1) throw new Error(`ref ${ref} is not a child`);
      children.splice(to, 0, node);
      inserted.push(node);
    },
    remove(node: string) {
      const at = children.indexOf(node);
      if (at === -1) throw new Error(`${node} is not a child`);
      children.splice(at, 1);
      removed.push(node);
    },
  };
  return { children, inserted, removed, ops };
}

function run(initial: string[], desired: string[], keep: string | null = null) {
  const p = parent(initial);
  reconcile([...initial], desired, p.ops, keep);
  expect(p.children).toEqual(desired);
  return p;
}

describe("reconcile", () => {
  test("an unchanged list touches nothing", () => {
    const p = run(["a", "b", "c"], ["a", "b", "c"]);
    expect(p.inserted).toEqual([]);
    expect(p.removed).toEqual([]);
  });
  test("removals and insertions leave the other nodes in place", () => {
    const p = run(["a", "b", "c", "d"], ["a", "x", "c", "d", "y"]);
    expect(p.removed).toEqual(["b"]);
    expect(p.inserted.toSorted()).toEqual(["x", "y"]);
  });
  test("a reorder moves only the nodes that are out of order", () => {
    const p = run(["a", "b", "c", "d", "e"], ["b", "c", "d", "e", "a"]);
    expect(p.inserted).toEqual(["a"]);
  });
  test("keep stays in place even when moving it would be cheaper", () => {
    // Without keep, "a" alone moves; with keep = "a", the others move around it.
    const p = run(["a", "b", "c", "d"], ["b", "c", "d", "a"], "a");
    expect(p.inserted).not.toContain("a");
    expect(p.inserted.toSorted()).toEqual(["b", "c", "d"]);
  });
  test("keep that is not desired is removed like any other node", () => {
    const p = run(["a", "b"], ["b"], "a");
    expect(p.removed).toEqual(["a"]);
  });
  test("from empty, and to empty", () => {
    expect(run([], ["a", "b"]).inserted).toEqual(["b", "a"]);
    expect(run(["a", "b"], []).removed).toEqual(["a", "b"]);
  });
  test("a replaced node takes its predecessor's place", () => {
    const p = run(["a", "b", "c"], ["a", "b2", "c"]);
    expect(p.removed).toEqual(["b"]);
    expect(p.inserted).toEqual(["b2"]);
  });
});

describe("stayingNodes", () => {
  test("is a longest run already in order", () => {
    expect([...stayingNodes(["a", "b", "c", "d", "e"], ["c", "a", "b", "d", "e"])].toSorted()).toEqual([
      "a",
      "b",
      "d",
      "e",
    ]);
  });
  test("always includes keep when it is in both lists", () => {
    const stay = stayingNodes(["a", "b", "c", "d", "e"], ["c", "a", "b", "d", "e"], "c");
    expect(stay.has("c")).toBe(true);
    expect([...stay].toSorted()).toEqual(["c", "d", "e"]);
  });
});
