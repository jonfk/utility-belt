import { expect, test } from "vite-plus/test";
import { acceptLabel, connectionLabel, describeAction, outcomeLabel, shortAge } from "../src/lib/format";

test("shortAge", () => {
  const now = 10_000_000_000;
  expect(shortAge(now - 10_000, now)).toBe("just now");
  expect(shortAge(now - 5 * 60_000, now)).toBe("5m ago");
  expect(shortAge(now - 3 * 3_600_000, now)).toBe("3h ago");
  expect(shortAge(now - 34 * 86_400_000, now)).toBe("34d ago");
  expect(shortAge(now - 200 * 86_400_000, now)).toBe("7mo ago");
});

test("acceptLabel", () => {
  expect(acceptLabel(9, 9)).toBe("Accept");
  expect(acceptLabel(7, 9)).toBe("Accept 7 of 9");
});

test("describeAction", () => {
  const names = (id: number) => (id === 12 ? "Terraform" : null);
  expect(describeAction({ type: "close" })).toBe("Close");
  expect(describeAction({ type: "bookmark", folder: "Other Bookmarks/JIRA", close: true })).toBe(
    "Bookmark into “Other Bookmarks/JIRA” and close",
  );
  expect(describeAction({ type: "group", groupId: 12 }, names)).toBe("Add to group “Terraform”");
  expect(describeAction({ type: "group", groupId: 99 }, names)).toBe("Add to group 99");
  expect(describeAction({ type: "group", title: "Docs", color: "blue" })).toBe("Group as “Docs” (blue)");
  expect(describeAction({ type: "move", index: -1 })).toBe("Move to the end");
  expect(describeAction({ type: "update_group", groupId: 12, title: "TF", collapsed: true }, names)).toBe(
    "Change group “Terraform”: rename to “TF”, collapse",
  );
  expect(describeAction({ type: "move_group", groupId: 12, index: 0, windowId: 3 }, names)).toBe(
    "Move group “Terraform” to the start of window 3",
  );
});

test("outcomeLabel flags changed tabs", () => {
  expect(outcomeLabel("skipped_changed", null)).toBe("changed since proposed");
  expect(outcomeLabel("done", null)).toBeNull();
  expect(outcomeLabel("error", "boom")).toBe("error: boom");
});

test("connectionLabel: no daemon reads as normal", () => {
  expect(connectionLabel("daemon_not_running").label).toBe("no agent connected right now; reviewing works without one");
  expect(connectionLabel("not_paired").title).toMatch(/tab-triage setup/);
  expect(connectionLabel("auth_failed").title).toMatch(/tab-triage setup.*reconnects by itself/);
  expect(connectionLabel("auth_failed").title).not.toMatch(/reload/);
});
