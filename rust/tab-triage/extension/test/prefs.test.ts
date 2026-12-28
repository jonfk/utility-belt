import { describe, expect, test } from "vite-plus/test";
import {
  PREFS_MAX_BYTES,
  parsePrefsFile,
  parsePrefsSaved,
  prefsContentProblem,
  prefsPanelView,
  prefsPath,
  prefsSetParams,
  utf8Length,
  type PrefsPanelState,
} from "../src/lib/prefs";
import { RpcError } from "../src/lib/types";

function code(fn: () => unknown): string | null {
  try {
    fn();
    return null;
  } catch (e) {
    return e instanceof RpcError ? e.code : "other";
  }
}

describe("wire shapes", () => {
  test("prefs.get result: content is text or null", () => {
    expect(parsePrefsFile({ path: "~/.config/tab-triage/work/AGENTS.md", content: "Keep docs.\n" })).toEqual({
      path: "~/.config/tab-triage/work/AGENTS.md",
      content: "Keep docs.\n",
    });
    expect(parsePrefsFile({ path: "p", content: null, extra: 1 })).toEqual({ path: "p", content: null });
    for (const bad of [null, [], {}, { path: 1, content: "" }, { path: "p" }, { path: "p", content: 3 }]) {
      expect(code(() => parsePrefsFile(bad))).toBe("internal");
    }
  });
  test("prefs.set result", () => {
    expect(parsePrefsSaved({ path: "p" })).toEqual({ path: "p" });
    expect(code(() => parsePrefsSaved({}))).toBe("internal");
  });
  test("prefs.set params are exactly {content}", () => {
    expect(prefsSetParams("a\nb")).toEqual({ content: "a\nb" });
    expect(prefsSetParams("")).toEqual({ content: "" });
    expect(code(() => prefsSetParams(undefined))).toBe("invalid_params");
    expect(code(() => prefsSetParams(3))).toBe("invalid_params");
  });
});

describe("size limit", () => {
  test("counts UTF-8 bytes, allows exactly the limit", () => {
    expect(utf8Length("é")).toBe(2);
    expect(prefsContentProblem("a".repeat(PREFS_MAX_BYTES))).toBeNull();
    expect(prefsContentProblem("a".repeat(PREFS_MAX_BYTES + 1))).toContain(`${PREFS_MAX_BYTES + 1} bytes`);
    expect(prefsContentProblem("é".repeat(PREFS_MAX_BYTES / 2 + 1))).not.toBeNull();
    expect(code(() => prefsSetParams("a".repeat(PREFS_MAX_BYTES + 1)))).toBe("invalid_params");
  });
  test("path for display", () => {
    expect(prefsPath("work")).toBe("~/.config/tab-triage/work/AGENTS.md");
  });
});

describe("prefsPanelView", () => {
  const base: PrefsPanelState = {
    named: true,
    connected: true,
    loaded: true,
    loading: false,
    saving: false,
    exists: true,
    dirty: false,
    tooLong: false,
    error: null,
  };
  const view = (over: Partial<PrefsPanelState>) => prefsPanelView({ ...base, ...over });

  test("loaded and unchanged: editable, nothing to save", () => {
    expect(view({})).toEqual({ notices: [], editable: true, canSave: false });
    expect(view({ dirty: true })).toEqual({ notices: [], editable: true, canSave: true });
  });
  test("unnamed: points at naming, cannot save", () => {
    const v = view({ named: false, loaded: false });
    expect(v.notices).toEqual(["unnamed"]);
    expect(v.editable).toBe(false);
    expect(v.canSave).toBe(false);
  });
  test("not connected before loading: nothing can be typed over an unseen file", () => {
    const v = view({ connected: false, loaded: false });
    expect(v.notices).toEqual(["disconnected"]);
    expect(v.editable).toBe(false);
    expect(v.canSave).toBe(false);
  });
  test("connection lost with unsaved text: the text stays editable and is said to be kept", () => {
    const v = view({ connected: false, dirty: true });
    expect(v.notices).toEqual(["unsaved_kept"]);
    expect(v.editable).toBe(true);
    expect(v.canSave).toBe(false);
  });
  test("a failed save shows the error and keeps the text", () => {
    const v = view({ dirty: true, error: "disk full" });
    expect(v.notices).toEqual(["error"]);
    expect(v.editable).toBe(true);
    expect(v.canSave).toBe(true);
  });
  test("no file yet, loading, saving, too long", () => {
    expect(view({ exists: false }).notices).toEqual(["no_file"]);
    expect(view({ exists: false, dirty: true }).notices).toEqual([]);
    expect(view({ loaded: false, loading: true })).toEqual({ notices: ["loading"], editable: false, canSave: false });
    expect(view({ dirty: true, saving: true })).toEqual({ notices: ["saving"], editable: false, canSave: false });
    expect(view({ dirty: true, tooLong: true })).toEqual({ notices: ["too_long"], editable: true, canSave: false });
  });
});
