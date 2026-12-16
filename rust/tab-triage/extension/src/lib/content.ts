// Page-text helpers for the `content` method.

/** Trims trailing spaces per line and collapses runs of blank lines to one. */
export function collapseBlankLines(text: string): string {
  return text
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .map((line) => line.replace(/[ \t ]+$/, ""))
    .join("\n")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

export function truncate(text: string, maxChars: number): { text: string; truncated: boolean } {
  if (text.length <= maxChars) return { text, truncated: false };
  return { text: text.slice(0, Math.max(0, maxChars)), truncated: true };
}

/** Whether the browser lets an extension script this URL at all. */
export function isScriptableUrl(url: string): boolean {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return false;
  }
  if (u.protocol !== "http:" && u.protocol !== "https:" && u.protocol !== "file:") return false;
  if (u.hostname === "chromewebstore.google.com") return false;
  if (u.hostname === "chrome.google.com" && u.pathname.startsWith("/webstore")) return false;
  if (u.hostname === "microsoftedge.microsoft.com" && u.pathname.startsWith("/addons")) return false;
  return true;
}
