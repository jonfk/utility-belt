import { expect, test } from "vite-plus/test";
import { collapseBlankLines, isScriptableUrl, truncate } from "../src/lib/content";

test("collapseBlankLines keeps single blank lines and trims", () => {
  expect(collapseBlankLines("\n\na\n\n\n\nb  \n \n\t\nc\r\n\r\n\r\nd\n\n")).toBe("a\n\nb\n\nc\n\nd");
});

test("truncate reports truncation", () => {
  expect(truncate("abcdef", 4)).toEqual({ text: "abcd", truncated: true });
  expect(truncate("abc", 4)).toEqual({ text: "abc", truncated: false });
});

test("isScriptableUrl rejects browser pages and stores", () => {
  expect(isScriptableUrl("https://example.com/")).toBe(true);
  expect(isScriptableUrl("file:///tmp/a.html")).toBe(true);
  expect(isScriptableUrl("chrome://settings")).toBe(false);
  expect(isScriptableUrl("chrome-extension://abc/review.html")).toBe(false);
  expect(isScriptableUrl("https://chromewebstore.google.com/detail/x")).toBe(false);
  expect(isScriptableUrl("https://chrome.google.com/webstore/x")).toBe(false);
  expect(isScriptableUrl("about:blank")).toBe(false);
  expect(isScriptableUrl("not a url")).toBe(false);
});
