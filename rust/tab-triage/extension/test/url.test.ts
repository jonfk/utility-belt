import { describe, expect, test } from "vite-plus/test";
import { displayUrl, duplicateSets, normalizeUrl } from "../src/lib/url";

describe("normalizeUrl", () => {
  test("drops a plain anchor", () => {
    expect(normalizeUrl("https://a.example/x?y=1#frag")).toBe("https://a.example/x?y=1");
    expect(normalizeUrl("https://a.example/x?y=1")).toBe("https://a.example/x?y=1");
    expect(normalizeUrl("https://a.example/#")).toBe("https://a.example/");
    expect(normalizeUrl("https://mail.example.com/#inbox")).toBe("https://mail.example.com/");
  });
  test("keeps a fragment that is a route or a query", () => {
    for (const url of [
      "https://deploy.example.com/#/applications/alpha/executions",
      "https://search.example.com/#q=logs&t=All",
      "https://a.example/#a=1",
      "https://a.example/#a&b",
      "https://a.example/page#section/sub",
    ]) {
      expect(normalizeUrl(url)).toBe(url);
    }
  });
});

const tab = (id: number, url: string, title = `t${id}`) => ({ id, url, title });

describe("duplicateSets", () => {
  test("equal URLs are duplicates whatever the titles", () => {
    expect(
      duplicateSets([
        tab(1, "https://b.example/", "Before"),
        tab(2, "https://a.example/"),
        tab(3, "https://b.example/", "After"),
        tab(4, "https://a.example/?q"),
      ]),
    ).toEqual([[1, 3]]);
  });
  test("plain anchors are duplicates only with equal titles", () => {
    expect(
      duplicateSets([
        tab(1, "https://docs.example.com/cli#usage", "CLI"),
        tab(2, "https://docs.example.com/cli#install", "CLI"),
      ]),
    ).toEqual([[1, 2]]);
    expect(
      duplicateSets([
        tab(1, "https://docs.example.com/cli#usage", "Usage"),
        tab(2, "https://docs.example.com/cli#install", "Install"),
      ]),
    ).toEqual([]);
  });
  test("an empty title never matches on the normalized URL", () => {
    expect(duplicateSets([tab(1, "https://a.example/#x", ""), tab(2, "https://a.example/#y", "")])).toEqual([]);
    expect(duplicateSets([tab(1, "https://a.example/#x", ""), tab(2, "https://a.example/#x", "")])).toEqual([[1, 2]]);
  });
  test("single-word hash routes with different titles stay apart", () => {
    expect(
      duplicateSets([
        tab(1, "https://mail.example.com/#inbox", "Inbox (3)"),
        tab(2, "https://mail.example.com/#sent", "Sent"),
      ]),
    ).toEqual([]);
  });
  test("hash-routed pages of one app are not duplicates", () => {
    const app = "https://deploy.example.com/#/applications";
    expect(
      duplicateSets([
        tab(1, `${app}/alpha/executions`, "Deploy"),
        tab(2, `${app}/beta/clusters`, "Deploy"),
        tab(3, `${app}/gamma/executions`, "Deploy"),
        tab(4, `${app}/alpha/executions`, "Deploy"),
      ]),
    ).toEqual([[1, 4]]);
  });
  test("searches in the fragment are not duplicates", () => {
    expect(
      duplicateSets([
        tab(1, "https://search.example.com/#q=logs&t=All", "Search"),
        tab(2, "https://search.example.com/#q=billing&t=All", "Search"),
      ]),
    ).toEqual([]);
  });
  test("sets are connected components, in order of first appearance, ids in input order", () => {
    const sets = duplicateSets([
      tab(10, "https://c.example/", "C"),
      tab(101, "https://a.example/x#one", "A"),
      tab(102, "https://b.example/"),
      // Same URL as 101, different title: joins through the URL.
      tab(205, "https://a.example/x#one", "A, later"),
      // Same page and title as 205 but another anchor: joins through 205.
      tab(310, "https://a.example/x#two", "A, later"),
      tab(400, "https://b.example/"),
      tab(401, "https://a.example/x?q", "A"),
      tab(500, ""),
      tab(501, ""),
    ]);
    expect(sets).toEqual([
      [101, 205, 310],
      [102, 400],
    ]);
  });
  test("no duplicates gives an empty list", () => {
    expect(duplicateSets([tab(1, "https://a.example")])).toEqual([]);
  });
});

describe("displayUrl", () => {
  test("splits host and path", () => {
    expect(displayUrl("https://example.com/a/b?c=1")).toEqual({ host: "example.com", path: "/a/b?c=1" });
    expect(displayUrl("chrome://extensions/")).toEqual({ host: "chrome", path: "extensions/" });
  });
  test("keeps the fragment, which names the page in a hash-routed app", () => {
    expect(displayUrl("https://deploy.example.com/#/applications/alpha")).toEqual({
      host: "deploy.example.com",
      path: "/#/applications/alpha",
    });
    expect(displayUrl("https://example.com/a/b?c=1#d")).toEqual({ host: "example.com", path: "/a/b?c=1#d" });
  });
});
