// Bookmark tree shaping and folder-path resolution, over plain tree nodes.
import type { BookmarkFolderNode, BookmarkNode } from "./types";
import { normalizeUrl } from "./url";

/** The subset of chrome.bookmarks.BookmarkTreeNode this module reads. */
export interface RawBookmarkNode {
  id: string;
  title: string;
  url?: string | undefined;
  folderType?: string | undefined;
  children?: RawBookmarkNode[] | undefined;
}

type RootKind = "bar" | "other" | "mobile" | "managed" | "unknown";

const ROOT_ALIASES: Record<RootKind, string[]> = {
  bar: ["bookmarks bar", "bookmarks", "bookmark bar", "favorites bar", "favourites bar", "favorites", "favourites"],
  other: ["other bookmarks", "other favorites", "other favourites"],
  mobile: ["mobile bookmarks", "mobile favorites", "mobile favourites"],
  managed: [],
  unknown: [],
};

function rootKind(node: RawBookmarkNode, position: number): RootKind {
  switch (node.folderType) {
    case "bookmarks-bar":
      return "bar";
    case "other":
      return "other";
    case "mobile":
      return "mobile";
    case "managed":
      return "managed";
  }
  if (node.id === "1" || position === 0) return "bar";
  if (node.id === "2" || position === 1) return "other";
  if (node.id === "3" || position === 2) return "mobile";
  return "unknown";
}

export function splitPath(path: string): string[] {
  return path
    .split("/")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

/** Finds the root a path's first segment names, case-insensitively. */
export function matchRoot(roots: readonly RawBookmarkNode[], segment: string): RawBookmarkNode | null {
  const want = segment.toLowerCase();
  for (const [i, root] of roots.entries()) {
    if (root.url) continue;
    if (root.title.toLowerCase() === want) return root;
    if (ROOT_ALIASES[rootKind(root, i)].includes(want)) return root;
  }
  return null;
}

export function otherBookmarksRoot(roots: readonly RawBookmarkNode[]): RawBookmarkNode | null {
  for (const [i, root] of roots.entries()) if (!root.url && rootKind(root, i) === "other") return root;
  return roots.find((r) => !r.url) ?? null;
}

export interface FolderPlan {
  /** Id of the deepest folder of the path that already exists. */
  parentId: string;
  /** Titles still to create below `parentId`, outermost first. Empty when the folder exists. */
  toCreate: string[];
  /** Canonical path (existing titles keep their stored spelling). */
  path: string;
}

/**
 * Resolves a folder path like "Other Bookmarks/JIRA/Done" against the tree roots
 * (the children of getTree()[0]). If the first segment names no root, the whole
 * path goes under Other Bookmarks. Existing folders match exactly first, then
 * case-insensitively.
 */
export function planFolderPath(roots: readonly RawBookmarkNode[], path: string): FolderPlan {
  const segments = splitPath(path);
  if (segments.length === 0) throw new Error("empty bookmark folder path");
  let current = matchRoot(roots, segments[0]!);
  let rest: string[];
  if (current) {
    rest = segments.slice(1);
  } else {
    current = otherBookmarksRoot(roots);
    if (!current) throw new Error("no bookmark root to create folders in");
    rest = segments;
  }
  let node: RawBookmarkNode = current;
  const canonical = [node.title];
  for (let i = 0; i < rest.length; i++) {
    const seg = rest[i]!;
    const folders: RawBookmarkNode[] = (node.children ?? []).filter((c) => !c.url);
    const next: RawBookmarkNode | undefined =
      folders.find((c) => c.title === seg) ?? folders.find((c) => c.title.toLowerCase() === seg.toLowerCase());
    if (!next) {
      return { parentId: node.id, toCreate: rest.slice(i), path: [...canonical, ...rest.slice(i)].join("/") };
    }
    canonical.push(next.title);
    node = next;
  }
  return { parentId: node.id, toCreate: [], path: canonical.join("/") };
}

/** Shapes the tree for the `bookmarks` method: roots unwrapped, paths and direct URL counts added. */
export function mapBookmarkTree(roots: readonly RawBookmarkNode[], foldersOnly: boolean): BookmarkNode[] {
  const mapNode = (node: RawBookmarkNode, parentPath: string | null): BookmarkNode | null => {
    if (node.url !== undefined) {
      return foldersOnly ? null : { id: node.id, title: node.title, url: node.url };
    }
    const path = parentPath === null ? node.title : `${parentPath}/${node.title}`;
    const kids = node.children ?? [];
    const children: BookmarkNode[] = [];
    for (const child of kids) {
      const mapped = mapNode(child, path);
      if (mapped) children.push(mapped);
    }
    return {
      id: node.id,
      title: node.title,
      path,
      urlCount: kids.filter((c) => c.url !== undefined).length,
      children,
    };
  };
  const out: BookmarkNode[] = [];
  for (const root of roots) {
    const mapped = mapNode(root, null);
    if (mapped) out.push(mapped);
  }
  return out;
}

/**
 * Where each URL is bookmarked: fragment-less URL → paths of the folders that
 * hold it, in tree order, each folder once. Built from the tree roots (the
 * children of getTree()[0]).
 */
export function bookmarkFolderIndex(roots: readonly RawBookmarkNode[]): Map<string, string[]> {
  const index = new Map<string, string[]>();
  const walk = (folder: RawBookmarkNode, path: string) => {
    for (const child of folder.children ?? []) {
      if (child.url === undefined) {
        walk(child, `${path}/${child.title}`);
      } else if (child.url) {
        const key = normalizeUrl(child.url);
        const paths = index.get(key);
        if (!paths) index.set(key, [path]);
        else if (!paths.includes(path)) paths.push(path);
      }
    }
  };
  for (const root of roots) if (root.url === undefined) walk(root, root.title);
  return index;
}

/** Every folder path in a mapped tree, depth-first. */
export function folderPaths(nodes: readonly BookmarkNode[]): string[] {
  const out: string[] = [];
  const walk = (n: BookmarkNode) => {
    if ("url" in n) return;
    const folder = n as BookmarkFolderNode;
    out.push(folder.path);
    for (const c of folder.children) walk(c);
  };
  for (const n of nodes) walk(n);
  return out;
}
