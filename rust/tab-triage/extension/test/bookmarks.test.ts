import { describe, expect, test } from "vite-plus/test";
import {
  bookmarkFolderIndex,
  folderPaths,
  mapBookmarkTree,
  planFolderPath,
  type RawBookmarkNode,
} from "../src/lib/bookmarks";

const roots: RawBookmarkNode[] = [
  {
    id: "1",
    title: "Bookmarks bar",
    folderType: "bookmarks-bar",
    children: [
      { id: "10", title: "News", url: "https://news.example" },
      { id: "11", title: "Work", children: [{ id: "12", title: "Docs", url: "https://docs.example" }] },
    ],
  },
  {
    id: "2",
    title: "Other bookmarks",
    folderType: "other",
    children: [
      {
        id: "20",
        title: "JIRA",
        children: [
          { id: "21", title: "A", url: "https://a" },
          { id: "22", title: "B", url: "https://b" },
          { id: "23", title: "Done", children: [] },
        ],
      },
    ],
  },
  { id: "3", title: "Mobile bookmarks", folderType: "mobile", children: [] },
];

describe("planFolderPath", () => {
  test("matches roots case-insensitively and by alias", () => {
    expect(planFolderPath(roots, "Other Bookmarks/JIRA")).toEqual({
      parentId: "20",
      toCreate: [],
      path: "Other bookmarks/JIRA",
    });
    expect(planFolderPath(roots, "bookmarks/Work")).toEqual({
      parentId: "11",
      toCreate: [],
      path: "Bookmarks bar/Work",
    });
    expect(planFolderPath(roots, "Bookmarks Bar")).toEqual({ parentId: "1", toCreate: [], path: "Bookmarks bar" });
    expect(planFolderPath(roots, "mobile bookmarks/x").parentId).toBe("3");
  });
  test("creates the missing tail", () => {
    expect(planFolderPath(roots, "Other Bookmarks/JIRA/Done/2026/Q4")).toEqual({
      parentId: "23",
      toCreate: ["2026", "Q4"],
      path: "Other bookmarks/JIRA/Done/2026/Q4",
    });
  });
  test("an unknown first segment goes under Other Bookmarks", () => {
    expect(planFolderPath(roots, "JIRA/new")).toEqual({
      parentId: "20",
      toCreate: ["new"],
      path: "Other bookmarks/JIRA/new",
    });
    expect(planFolderPath(roots, "Reading/Later")).toEqual({
      parentId: "2",
      toCreate: ["Reading", "Later"],
      path: "Other bookmarks/Reading/Later",
    });
  });
  test("folder matches are case-insensitive, ignore URL nodes and empty segments", () => {
    expect(planFolderPath(roots, "/other bookmarks//jira/")).toEqual({
      parentId: "20",
      toCreate: [],
      path: "Other bookmarks/JIRA",
    });
    expect(planFolderPath(roots, "Bookmarks bar/News")).toEqual({
      parentId: "1",
      toCreate: ["News"],
      path: "Bookmarks bar/News",
    });
  });
  test("works without folderType by position", () => {
    const plain = roots.map(({ folderType: _f, ...r }) => r);
    expect(planFolderPath(plain, "Other Bookmarks/JIRA").parentId).toBe("20");
    expect(planFolderPath(plain, "Bookmarks/Work").parentId).toBe("11");
  });
  test("rejects an empty path", () => {
    expect(() => planFolderPath(roots, " / ")).toThrow();
  });
});

describe("mapBookmarkTree", () => {
  test("adds paths and direct url counts", () => {
    const tree = mapBookmarkTree(roots, false);
    expect(tree[1]).toEqual({
      id: "2",
      title: "Other bookmarks",
      path: "Other bookmarks",
      urlCount: 0,
      children: [
        {
          id: "20",
          title: "JIRA",
          path: "Other bookmarks/JIRA",
          urlCount: 2,
          children: [
            { id: "21", title: "A", url: "https://a" },
            { id: "22", title: "B", url: "https://b" },
            { id: "23", title: "Done", path: "Other bookmarks/JIRA/Done", urlCount: 0, children: [] },
          ],
        },
      ],
    });
  });
  test("foldersOnly drops url nodes but keeps counts", () => {
    const tree = mapBookmarkTree(roots, true);
    expect(folderPaths(tree)).toEqual([
      "Bookmarks bar",
      "Bookmarks bar/Work",
      "Other bookmarks",
      "Other bookmarks/JIRA",
      "Other bookmarks/JIRA/Done",
      "Mobile bookmarks",
    ]);
    const bar = tree[0] as { urlCount: number; children: unknown[] };
    expect(bar.urlCount).toBe(1);
    expect(bar.children).toHaveLength(1);
  });
});

describe("bookmarkFolderIndex", () => {
  test("maps each URL to the folders that hold it", () => {
    const index = bookmarkFolderIndex(roots);
    expect(index.get("https://news.example")).toEqual(["Bookmarks bar"]);
    expect(index.get("https://docs.example")).toEqual(["Bookmarks bar/Work"]);
    expect(index.get("https://a")).toEqual(["Other bookmarks/JIRA"]);
    expect(index.get("https://nowhere")).toBeUndefined();
  });
  test("ignores fragments, lists a folder once, keeps tree order", () => {
    const index = bookmarkFolderIndex([
      {
        id: "1",
        title: "Bar",
        children: [
          { id: "2", title: "One", url: "https://x.example/page#top" },
          { id: "3", title: "Two", url: "https://x.example/page#end" },
          { id: "4", title: "Sub", children: [{ id: "5", title: "Three", url: "https://x.example/page" }] },
        ],
      },
    ]);
    expect(index.get("https://x.example/page")).toEqual(["Bar", "Bar/Sub"]);
    expect(index.size).toBe(1);
  });
  test("keeps a fragment that is a route, so one hash route does not mark another", () => {
    const index = bookmarkFolderIndex([
      {
        id: "1",
        title: "Bar",
        children: [
          { id: "2", title: "Alpha", url: "https://deploy.example.com/#/applications/alpha" },
          { id: "3", title: "Logs", url: "https://search.example.com/#q=logs&t=All" },
        ],
      },
    ]);
    expect(index.get("https://deploy.example.com/#/applications/alpha")).toEqual(["Bar"]);
    expect(index.get("https://deploy.example.com/#/applications/beta")).toBeUndefined();
    expect(index.get("https://deploy.example.com/")).toBeUndefined();
    expect(index.get("https://search.example.com/#q=billing&t=All")).toBeUndefined();
  });
});
