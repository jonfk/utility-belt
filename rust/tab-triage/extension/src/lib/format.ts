// Display helpers for the review page. No DOM, no browser APIs.
import type { Action, Batch, ConnectionState, Outcome } from "./types";

/** "just now", "5m", "3h", "34d", "5mo", "2y" — compact relative age. */
export function shortAge(then: number, now: number): string {
  const s = Math.max(0, Math.round((now - then) / 1000));
  if (s < 45) return "just now";
  const m = Math.round(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h}h ago`;
  const d = Math.round(h / 24);
  if (d < 60) return `${d}d ago`;
  const mo = Math.round(d / 30);
  if (mo < 24) return `${mo}mo ago`;
  return `${Math.round(d / 365)}y ago`;
}

export function plural(n: number, word: string, pluralWord = `${word}s`): string {
  return `${n} ${n === 1 ? word : pluralWord}`;
}

export type GroupName = (groupId: number) => string | null;

function quoted(s: string): string {
  return `“${s}”`;
}

function groupLabel(groupId: number, name: GroupName): string {
  const n = name(groupId);
  return n === null ? `group ${groupId}` : n ? `group ${quoted(n)}` : "untitled group";
}

function position(index: number): string {
  return index === -1 ? "the end" : index === 0 ? "the start" : `position ${index + 1}`;
}

/** One clear sentence for an action. */
export function describeAction(action: Action, name: GroupName = () => null): string {
  switch (action.type) {
    case "close":
      return "Close";
    case "bookmark":
      return `Bookmark into ${quoted(action.folder)}${action.close ? " and close" : ""}`;
    case "group":
      if ("groupId" in action) return `Add to ${groupLabel(action.groupId, name)}`;
      return `Group as ${quoted(action.title || "untitled")}${action.color ? ` (${action.color})` : ""}${
        action.windowId !== undefined ? ` in window ${action.windowId}` : ""
      }`;
    case "ungroup":
      return "Remove from their groups";
    case "update_group": {
      const parts: string[] = [];
      if (action.title !== undefined) parts.push(`rename to ${quoted(action.title)}`);
      if (action.color !== undefined) parts.push(`colour ${action.color}`);
      if (action.collapsed !== undefined) parts.push(action.collapsed ? "collapse" : "expand");
      return `Change ${groupLabel(action.groupId, name)}: ${parts.join(", ")}`;
    }
    case "move":
      return `Move to ${position(action.index)}${action.windowId !== undefined ? ` of window ${action.windowId}` : ""}`;
    case "move_group":
      return `Move ${groupLabel(action.groupId, name)} to ${position(action.index)}${
        action.windowId !== undefined ? ` of window ${action.windowId}` : ""
      }`;
  }
}

export function outcomeLabel(outcome: Outcome, error: string | null): string | null {
  switch (outcome) {
    case "skipped_changed":
      return "changed since proposed";
    case "skipped_gone":
      return "already closed";
    case "skipped_unselected":
      return "excluded";
    case "error":
      return error ? `error: ${error}` : "error";
    default:
      return null;
  }
}

export function statusLabel(b: Batch): string {
  switch (b.status) {
    case "expired":
      return b.expiredReason === "new_session"
        ? "expired (new session)"
        : b.expiredReason === "browser_restart"
          ? "expired (browser restart)"
          : b.expiredReason === "timeout"
            ? "expired (24 h)"
            : "expired";
    default:
      return b.status;
  }
}

export function byWho(b: Batch): string | null {
  if (b.resolvedBy === "user") return "by you";
  if (b.resolvedBy === "agent") return "by agent";
  return null;
}

/** Label for the accept button: "Accept" or "Accept 7 of 9". */
export function acceptLabel(selected: number, total: number): string {
  return selected === total ? "Accept" : `Accept ${selected} of ${total}`;
}

/** The review page's connection indicator: a short label and a longer tooltip. */
export function connectionLabel(state: ConnectionState): { label: string; title: string } {
  switch (state) {
    case "connected":
      return {
        label: "connected to tab-triage",
        title: "Connected to the tab-triage daemon: an agent can reach this profile.",
      };
    case "connecting":
      return { label: "connecting", title: "Connecting to the tab-triage daemon." };
    case "daemon_not_running":
      return {
        label: "no agent connected right now; reviewing works without one",
        title: "tab-triage is not running. The extension connects by itself when an agent starts it.",
      };
    case "not_paired":
      return { label: "not set up", title: "Run tab-triage setup and load the extension from the folder it prints." };
    case "auth_failed":
      return {
        label: "pairing mismatch",
        title:
          "The pairing secret does not match. Run tab-triage setup; the extension reconnects by itself within about half a minute.",
      };
  }
}
