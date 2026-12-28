// The per-profile preferences file (`~/.config/tab-triage/<name>/AGENTS.md`),
// read and written by the daemon on the review page's behalf through the
// extension → daemon requests `prefs.get` and `prefs.set`. No DOM.
import { RpcError } from "./types";

/** The daemon refuses longer content. */
export const PREFS_MAX_BYTES = 65_536;

/** `prefs.get`'s result; `content` is null when there is no file yet. */
export interface PrefsFile {
  path: string;
  content: string | null;
}

/** Where the daemon keeps a named profile's preferences, for display before it has said so. */
export function prefsPath(name: string): string {
  return `~/.config/tab-triage/${name}/AGENTS.md`;
}

export function utf8Length(text: string): number {
  return new TextEncoder().encode(text).length;
}

/** Why `content` cannot be saved, or null. */
export function prefsContentProblem(content: string): string | null {
  const bytes = utf8Length(content);
  return bytes > PREFS_MAX_BYTES
    ? `The preferences are ${bytes} bytes; the limit is ${PREFS_MAX_BYTES}. Shorten them to save.`
    : null;
}

function malformed(method: string): never {
  throw new RpcError("internal", `the daemon's answer to ${method} is malformed`);
}

/** Checks the daemon's `prefs.get` result. */
export function parsePrefsFile(raw: unknown): PrefsFile {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) malformed("prefs.get");
  const r = raw as Record<string, unknown>;
  if (typeof r.path !== "string") malformed("prefs.get");
  if (r.content !== null && typeof r.content !== "string") malformed("prefs.get");
  return { path: r.path, content: r.content };
}

/** Checks the daemon's `prefs.set` result. */
export function parsePrefsSaved(raw: unknown): { path: string } {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) malformed("prefs.set");
  const r = raw as Record<string, unknown>;
  if (typeof r.path !== "string") malformed("prefs.set");
  return { path: r.path };
}

/** `prefs.set`'s params, or invalid_params when the content is not a string or too long. */
export function prefsSetParams(raw: unknown): { content: string } {
  if (typeof raw !== "string") throw new RpcError("invalid_params", "content must be a string");
  const problem = prefsContentProblem(raw);
  if (problem) throw new RpcError("invalid_params", problem);
  return { content: raw };
}

// ------------------------------------------------------------- the panel

export type PrefsNotice =
  | "unnamed"
  | "disconnected"
  | "loading"
  | "saving"
  | "no_file"
  | "too_long"
  | "error"
  | "unsaved_kept";

export interface PrefsPanelState {
  named: boolean;
  connected: boolean;
  /** The file's content has been loaded into the box since the panel opened. */
  loaded: boolean;
  loading: boolean;
  saving: boolean;
  /** The file existed when last loaded or saved. */
  exists: boolean;
  /** The box differs from what was last loaded or saved. */
  dirty: boolean;
  tooLong: boolean;
  /** The last load or save failed with this message. */
  error: string | null;
}

/**
 * What the panel shows: which notices, in order, whether the box can be
 * edited, and whether Save is enabled. Text is only editable once the file
 * has been loaded, so a save can never replace a file the person has not
 * seen; once loaded, it stays editable whatever happens to the connection.
 */
export function prefsPanelView(s: PrefsPanelState): { notices: PrefsNotice[]; editable: boolean; canSave: boolean } {
  const notices: PrefsNotice[] = [];
  if (!s.named) notices.push("unnamed");
  else if (!s.connected) notices.push(s.dirty ? "unsaved_kept" : "disconnected");
  if (s.error !== null) notices.push("error");
  if (s.loading) notices.push("loading");
  if (s.saving) notices.push("saving");
  if (s.tooLong) notices.push("too_long");
  if (s.loaded && !s.exists && !s.dirty && !s.loading) notices.push("no_file");
  const editable = s.loaded && !s.saving;
  const canSave = s.named && s.connected && s.loaded && s.dirty && !s.loading && !s.saving && !s.tooLong;
  return { notices, editable, canSave };
}
