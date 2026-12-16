import { describe, expect, test } from "vite-plus/test";
import { displayUrl, duplicateSets, normalizeUrl } from "../src/lib/url";

describe("normalizeUrl", () => {
  test("drops the fragment only", () => {
    expect(normalizeUrl("https://a.com/x?y=1#frag")).toBe("https://a.com/x?y=1");
    expect(normalizeUrl("https://a.com/x?y=1")).toBe("https://a.com/x?y=1");
    expect(normalizeUrl("https://a.com/#")).toBe("https://a.com/");
  });
});

describe("duplicateSets", () => {
  test("groups tabs whose URLs match after dropping the fragment", () => {
    const sets = duplicateSets([
      { id: 101, url: "https://a.com/x#one" },
      { id: 102, url: "https://b.com/" },
      { id: 205, url: "https://a.com/x" },
      { id: 310, url: "https://a.com/x#two" },
      { id: 400, url: "https://b.com/" },
      { id: 401, url: "https://a.com/x?q" },
      { id: 500, url: "" },
      { id: 501, url: "" },
    ]);
    expect(sets).toEqual([
      [101, 205, 310],
      [102, 400],
    ]);
  });
  test("no duplicates gives an empty list", () => {
    expect(duplicateSets([{ id: 1, url: "https://a.com" }])).toEqual([]);
  });
});

describe("displayUrl", () => {
  test("splits host and path", () => {
    expect(displayUrl("https://example.com/a/b?c=1#d")).toEqual({ host: "example.com", path: "/a/b?c=1" });
    expect(displayUrl("chrome://extensions/")).toEqual({ host: "chrome", path: "extensions/" });
  });
});
