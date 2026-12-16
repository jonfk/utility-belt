// Review page: the person's view of sessions, proposals and what the agent did.
import { isGroupLevel, jsonEqual } from "./lib/batches";
import { folderPaths } from "./lib/bookmarks";
import {
  choiceAction,
  choiceProblem,
  initialChoice,
  MODES,
  modeOf,
  proposedGroupId,
  type Choice,
  type Mode,
} from "./lib/choice";
import {
  prefsContentProblem,
  prefsPanelView,
  prefsPath,
  PREFS_MAX_BYTES,
  type PrefsFile,
  type PrefsNotice,
} from "./lib/prefs";
import { reconcile } from "./lib/reconcile";
import {
  acceptLabel,
  byWho,
  connectionLabel,
  describeAction,
  outcomeLabel,
  plural,
  shortAge,
  statusLabel,
} from "./lib/format";
import { slugify } from "./lib/slug";
import { excludedTabIds, tickedCount, untickedPositions } from "./lib/ticks";
import {
  COLORS,
  type Action,
  type Batch,
  type BookmarkNode,
  type Color,
  type ConnectionRecord,
  type GroupInfo,
  type InstanceRecord,
  type Item,
  type RpcResponseMessage,
  type Session,
  type SessionSummary,
  type Snapshot,
  type Tab,
} from "./lib/types";
import { displayUrl } from "./lib/url";

// ------------------------------------------------------------------- rpc

class RpcFailure extends Error {
  constructor(
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

async function rpc<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
  const res = (await chrome.runtime.sendMessage({ type: "tab-triage-rpc", method, params })) as
    | RpcResponseMessage
    | undefined;
  if (!res) throw new RpcFailure("internal", "no response from the extension service worker");
  if (!res.ok) throw new RpcFailure(res.error.code, res.error.message);
  return res.result as T;
}

// ----------------------------------------------------------------- state

interface Draft {
  /** Positions in the batch of the unticked tabs (positions survive a tab id change). */
  unticked: Set<number>;
  note: string;
  /** The Close · Bookmark · Group switch; null for actions that have none. */
  choice: Choice | null;
}

const state = {
  instance: null as InstanceRecord | null,
  connection: null as ConnectionRecord | null,
  sessions: [] as SessionSummary[],
  /** null follows the current session. */
  pickedSessionId: null as string | null,
  session: null as Session | null,
  loaded: false,
  tabs: new Map<number, Tab>(),
  groups: new Map<number, GroupInfo>(),
  folders: [] as string[],
  drafts: new Map<string, Draft>(),
  expanded: new Set<string>(),
  collapsedPending: new Set<string>(),
  busy: new Set<string>(),
  focusedCard: null as string | null,
  focusedRow: new Map<string, number>(),
  renaming: false,
  /** Why the last name typed in the naming panel was refused. */
  namingError: null as string | null,
};

function draftFor(b: Batch): Draft {
  let d = state.drafts.get(b.id);
  if (!d) {
    d = {
      unticked: untickedPositions(b.items),
      note: "",
      choice: initialChoice(structuredClone(b.action)),
    };
    state.drafts.set(b.id, d);
  }
  return d;
}

/** The action accepting the card would run. */
function draftAction(b: Batch): Action {
  const c = draftFor(b).choice;
  return c ? choiceAction(c) : b.action;
}

const groupName = (id: number): string | null => {
  const g = state.groups.get(id);
  return g ? g.title : null;
};

// ------------------------------------------------------------------- dom

type Child = Node | string | null | undefined | false;
function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs: Record<string, string | number | boolean | undefined | null> = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "class") el.className = String(v);
    else if (v === true) el.setAttribute(k, "");
    else el.setAttribute(k, String(v));
  }
  for (const c of children) if (c !== null && c !== undefined && c !== false) el.append(c);
  return el;
}

const $ = <T extends HTMLElement>(sel: string): T => document.querySelector(sel) as T;

let toastTimer: ReturnType<typeof setTimeout> | null = null;
function toast(message: string, kind: "error" | "info" = "error"): void {
  const el = $("#toast");
  el.textContent = message;
  el.className = `toast ${kind} visible`;
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (el.className = "toast"), kind === "error" ? 6000 : 2500);
}

function favicon(url: string): HTMLImageElement {
  const src = new URL(chrome.runtime.getURL("/_favicon/"));
  src.searchParams.set("pageUrl", url);
  src.searchParams.set("size", "16");
  return h("img", { class: "favicon", src: src.toString(), alt: "", width: 16, height: 16, loading: "lazy" });
}

function swatch(color: Color, extra = ""): HTMLSpanElement {
  return h("span", { class: `swatch g-${color} ${extra}`.trim(), "aria-hidden": "true" });
}

// --------------------------------------------------------------- loading

let refreshTimer: ReturnType<typeof setTimeout> | null = null;
function scheduleRefresh(delay = 60): void {
  if (refreshTimer) clearTimeout(refreshTimer);
  refreshTimer = setTimeout(() => void refresh(), delay);
}

async function loadHeaderState(): Promise<void> {
  const got = await chrome.storage.local.get(["instance", "connection"]);
  state.instance = (got.instance as InstanceRecord | undefined) ?? null;
  state.connection = (got.connection as ConnectionRecord | undefined) ?? null;
}

async function refresh(): Promise<void> {
  try {
    await loadHeaderState();
    state.sessions = await rpc<SessionSummary[]>("session.list");
    const current = state.sessions.find((s) => s.current) ?? null;
    let id = state.pickedSessionId;
    if (id && !state.sessions.some((s) => s.id === id)) id = state.pickedSessionId = null;
    id ??= current?.id ?? state.sessions[0]?.id ?? null;
    state.session = id ? await rpc<Session>("session.show", { sessionId: id }) : null;
  } catch (e) {
    toast(`Could not load: ${(e as Error).message}`);
  }
  state.loaded = true;
  render();
}

let tabsTimer: ReturnType<typeof setTimeout> | null = null;
function scheduleTabs(delay = 300): void {
  if (tabsTimer) clearTimeout(tabsTimer);
  tabsTimer = setTimeout(() => void refreshTabs(), delay);
}

async function refreshTabs(): Promise<void> {
  try {
    const snap = await rpc<Snapshot>("snapshot");
    state.tabs = new Map(snap.tabs.map((t) => [t.id, t]));
    state.groups = new Map(snap.groups.map((g) => [g.id, g]));
    render();
  } catch (e) {
    console.warn("snapshot failed", e);
  }
}

let foldersTimer: ReturnType<typeof setTimeout> | null = null;
function scheduleFolders(): void {
  if (foldersTimer) clearTimeout(foldersTimer);
  foldersTimer = setTimeout(() => void refreshFolders(), 300);
}
async function refreshFolders(): Promise<void> {
  try {
    const tree = await rpc<BookmarkNode[]>("bookmarks", { foldersOnly: true });
    state.folders = folderPaths(tree);
    const list = $("#folder-paths");
    list.replaceChildren(...state.folders.map((p) => h("option", { value: p })));
  } catch (e) {
    console.warn("bookmarks failed", e);
  }
}

// ---------------------------------------------------------------- header

function renderHeader(): void {
  const inst = state.instance;
  const nameEl = $("#instance-name");
  if (!state.renaming) {
    nameEl.replaceChildren(
      h(
        "button",
        { class: "instance-name", type: "button", title: "Rename this browser profile's instance" },
        inst?.name ?? "unnamed",
      ),
    );
  }
  $("#browser-info").textContent = inst?.browser ?? "";

  const conn = state.connection?.state ?? "connecting";
  const { label, title } = connectionLabel(conn);
  const connEl = $("#connection");
  connEl.className = `conn conn-${conn}`;
  connEl.textContent = label;
  const lastError = state.connection?.lastError;
  connEl.title = lastError ? `${title}\n${lastError}` : title;

  const picker = $<HTMLSelectElement>("#session-picker");
  const viewing = state.session?.id ?? "";
  const options: [string, string][] =
    state.sessions.length === 0
      ? [["", "no sessions"]]
      : state.sessions.map((s) => [
          s.id,
          `${s.title || "Untitled session"} · ${s.id}${s.current ? " (current)" : ` · ${shortAge(s.createdAt, Date.now())}`}`,
        ]);
  // Rebuilt only when it changes, so an open or focused picker is left alone.
  const optionsKey = JSON.stringify([options, viewing]);
  if (picker.dataset.key !== optionsKey) {
    picker.dataset.key = optionsKey;
    picker.replaceChildren(
      ...options.map(([value, text]) => h("option", { value, selected: value === viewing && value !== "" }, text)),
    );
  }
  picker.disabled = state.sessions.length === 0;

  const s = state.session;
  const isCurrent = !!s?.current;
  const done = $<HTMLButtonElement>("#done");
  done.disabled = !s || !isCurrent || s.done;
  done.textContent = s?.done ? "Marked done" : "Done";
  done.title = isCurrent
    ? "Tell the agent you have finished reviewing (D)"
    : "Only the current session can be marked done";
  const undoAll = $<HTMLButtonElement>("#undo-session");
  undoAll.disabled = !s || !s.batches.some((b) => (b.status === "applied" || b.status === "accepted") && b.undoable);
  $("#readonly-note").hidden = !s || isCurrent;

  renderLinkBanner(conn);
}

const code = (text: string): HTMLElement => h("code", {}, text);

/** Explains the two connection states the person has to fix; the others need no banner. */
function renderLinkBanner(conn: ConnectionRecord["state"]): void {
  const banner = $("#link-banner");
  if (banner.dataset.state === conn) return;
  banner.dataset.state = conn;
  if (conn === "not_paired") {
    banner.replaceChildren(
      h("strong", {}, "This extension is not set up yet, "),
      "so no agent can reach this profile. Run ",
      code("tab-triage setup"),
      " and load the extension from the folder it prints (Load unpacked on the extensions page). Reviewing works without it.",
    );
  } else if (conn === "auth_failed") {
    banner.replaceChildren(
      h("strong", {}, "The pairing secret does not match "),
      "the running tab-triage, so this extension will not talk to it. Run ",
      code("tab-triage setup"),
      "; the extension reads the new pairing by itself and reconnects within about half a minute.",
    );
  } else {
    banner.replaceChildren();
  }
  banner.hidden = banner.childElementCount === 0;
}

function startRename(): void {
  state.renaming = true;
  const input = h("input", {
    class: "rename-input",
    type: "text",
    value: state.instance?.name ?? "",
    "aria-label": "Instance name",
    spellcheck: "false",
  });
  const finish = async (save: boolean) => {
    if (!state.renaming) return;
    state.renaming = false;
    const value = input.value.trim();
    if (save && value && value !== state.instance?.name) await rename(value);
    renderHeader();
  };
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") void finish(true);
    if (e.key === "Escape") {
      e.stopPropagation();
      void finish(false);
    }
  });
  input.addEventListener("blur", () => void finish(true));
  $("#instance-name").replaceChildren(input);
  input.focus();
  input.select();
}

async function rename(name: string): Promise<void> {
  try {
    const res = await rpc<{ name: string }>("instance.rename", { name });
    toast(`Renamed to ${res.name}`, "info");
  } catch (e) {
    toast(`Not renamed: ${(e as Error).message}`);
  }
}

/** The "Name this profile" panel, shown while the instance has no name. */
function renderNaming(): void {
  const el = $("#naming");
  const inst = state.instance;
  if (!inst || inst.name) {
    el.hidden = true;
    el.replaceChildren();
    state.namingError = null;
    return;
  }
  if (!el.hidden && el.childElementCount > 0) return; // keep the form the person may be typing in
  el.hidden = false;
  const input = h("input", {
    type: "text",
    id: "naming-input",
    name: "name",
    placeholder: "e.g. work or personal",
    autocomplete: "off",
    spellcheck: "false",
    "aria-describedby": "naming-preview naming-error",
  });
  const preview = h("span", { id: "naming-preview", class: "naming-preview muted" });
  const save = h("button", { type: "submit", class: "primary" }, "Save");
  const error = h("p", { id: "naming-error", class: "naming-error", role: "alert", hidden: true });
  const update = () => {
    const slug = slugify(input.value);
    preview.replaceChildren(
      ...(input.value.trim() === ""
        ? []
        : slug
          ? ["saved as ", h("code", {}, slug)]
          : ["use at least one letter or digit"]),
    );
    save.disabled = !slug;
    error.hidden = !state.namingError;
    error.textContent = state.namingError ?? "";
  };
  input.addEventListener("input", () => {
    state.namingError = null;
    update();
  });
  const form = h(
    "form",
    { class: "naming-form" },
    h("label", { for: "naming-input", class: "naming-title" }, "Name this profile"),
    input,
    preview,
    save,
  );
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const value = input.value.trim();
    if (!slugify(value) || save.disabled) return;
    save.disabled = true;
    void rpc<{ name: string }>("instance.rename", { name: value }).then(
      (res) => {
        state.namingError = null;
        toast(`Named this profile ${res.name}`, "info");
      },
      (err: unknown) => {
        state.namingError = (err as Error).message;
        update();
        input.focus();
      },
    );
  });
  el.replaceChildren(
    form,
    h(
      "p",
      { class: "naming-help muted" },
      "Your agent uses the name to tell this browser profile apart from others, and to keep notes for it. Lowercase letters, digits and dashes.",
    ),
    error,
  );
  update();
}

// ----------------------------------------------------------- preferences

/**
 * The Preferences panel: the profile's AGENTS.md, which the agent reads at the
 * start of every run. The daemon reads and writes the file; the panel is
 * static HTML that no re-render touches, so the text and the focus stay put.
 */
const prefs = {
  open: false,
  /** The file was loaded into the box since the panel opened; only then can it be edited. */
  loaded: false,
  loading: false,
  saving: false,
  /** The file's content as last loaded or saved; the box is dirty when it differs. */
  base: "",
  exists: false,
  path: null as string | null,
  error: null as string | null,
};

const prefsText = (): HTMLTextAreaElement => $<HTMLTextAreaElement>("#prefs-text");
const prefsDirty = (): boolean => prefs.loaded && prefsText().value !== prefs.base;

function prefsView() {
  return prefsPanelView({
    named: !!state.instance?.name,
    connected: state.connection?.state === "connected",
    loaded: prefs.loaded,
    loading: prefs.loading,
    saving: prefs.saving,
    exists: prefs.exists,
    dirty: prefsDirty(),
    tooLong: prefs.loaded && prefsContentProblem(prefsText().value) !== null,
    error: prefs.error,
  });
}

const daemonHint = (): Child[] => [
  "The file is saved through the tab-triage daemon, which runs while an agent is working or after any ",
  code("tab-triage"),
  " command.",
];

function prefsNotice(n: PrefsNotice): HTMLElement {
  switch (n) {
    case "unnamed":
      return h(
        "p",
        { class: "warn" },
        "Name this profile first: preferences are kept per profile name.",
        h("button", { type: "button", "data-prefs-action": "name" }, "Name this profile"),
      );
    case "disconnected":
      return h(
        "p",
        { class: "warn" },
        "Not connected to tab-triage, so the file cannot be loaded yet. ",
        ...daemonHint(),
      );
    case "unsaved_kept":
      return h(
        "p",
        { class: "warn" },
        "Not connected to tab-triage. Your changes are not saved yet; they stay here until you can save them. ",
        ...daemonHint(),
      );
    case "error":
      return h("p", { class: "error" }, prefs.error ?? "");
    case "loading":
      return h("p", {}, "Loading…");
    case "saving":
      return h("p", {}, "Saving…");
    case "too_long":
      return h("p", { class: "error" }, prefsContentProblem(prefsText().value) ?? "");
    case "no_file":
      return h("p", {}, "There is no preferences file yet; Save creates it.");
  }
}

/** Updates everything in the panel except the text itself. */
function renderPrefs(): void {
  const openBtn = $("#prefs-open");
  openBtn.setAttribute("aria-expanded", String(prefs.open));
  if (!prefs.open) return;
  const name = state.instance?.name ?? null;
  const text = prefsText();
  const view = prefsView();
  $("#prefs-path").textContent = prefs.path ?? (name ? prefsPath(name) : "");
  // readOnly, never disabled: disabling the focused box would drop the focus.
  text.readOnly = !view.editable;
  $<HTMLButtonElement>("#prefs-save").disabled = !view.canSave;
  const notices = $("#prefs-notices");
  const key = JSON.stringify([view.notices, prefs.error, view.notices.includes("too_long") ? text.value.length : 0]);
  if (notices.dataset.key !== key) {
    notices.dataset.key = key;
    notices.replaceChildren(...view.notices.map(prefsNotice));
  }
  const bytes = prefs.loaded ? new TextEncoder().encode(text.value).length : 0;
  const size = $("#prefs-size");
  size.textContent = bytes > PREFS_MAX_BYTES * 0.9 ? `${bytes} of ${PREFS_MAX_BYTES} bytes` : "";
  size.classList.toggle("error", bytes > PREFS_MAX_BYTES);
}

/** Loads the file into the box, unless the box holds changes not yet saved. */
async function loadPrefs(): Promise<void> {
  if (prefs.loading || prefsDirty()) return;
  if (!state.instance?.name || state.connection?.state !== "connected") {
    renderPrefs();
    return;
  }
  prefs.loading = true;
  prefs.error = null;
  renderPrefs();
  try {
    const file = await rpc<PrefsFile>("prefs.get");
    prefs.path = file.path;
    if (prefs.open && !prefsDirty()) {
      prefs.base = file.content ?? "";
      prefs.exists = file.content !== null;
      prefsText().value = prefs.base;
      prefs.loaded = true;
    }
  } catch (e) {
    prefs.error = `Could not load the preferences: ${(e as Error).message}`;
  } finally {
    prefs.loading = false;
    renderPrefs();
  }
}

async function savePrefs(): Promise<void> {
  if (!prefs.open || !prefsView().canSave) return;
  const content = prefsText().value;
  prefs.saving = true;
  prefs.error = null;
  renderPrefs();
  try {
    // Someone (the agent, an editor) may have changed the file since it was loaded.
    const now = await rpc<PrefsFile>("prefs.get");
    if (
      ((now.content ?? "") !== prefs.base || (now.content !== null) !== prefs.exists) &&
      !confirm("The preferences file changed since this panel loaded it. Replace it with your text?")
    ) {
      prefs.error =
        "Not saved: the file changed since it was loaded. Copy your text, then close and reopen the panel to see the new version.";
      return;
    }
    const res = await rpc<{ path: string }>("prefs.set", { content });
    prefs.path = res.path;
    prefs.base = content;
    prefs.exists = true;
    toast("Preferences saved", "info");
  } catch (e) {
    prefs.error = `Not saved: ${(e as Error).message}`;
  } finally {
    prefs.saving = false;
    renderPrefs();
  }
}

function openPrefs(): void {
  const panel = $("#prefs");
  prefs.open = true;
  panel.hidden = false;
  prefs.error = null;
  renderPrefs();
  panel.scrollIntoView({ block: "nearest" });
  // Focus the box at once, even before it is editable, so no keystroke reaches the page's shortcuts.
  prefsText().focus();
  void loadPrefs();
}

/** Closes the panel, asking first when that would discard unsaved text. Returns whether it closed. */
function closePrefs(): boolean {
  if (!prefs.open || prefs.saving) return false;
  if (prefsDirty() && !confirm("Discard your unsaved changes to the preferences?")) return false;
  const panel = $("#prefs");
  const hadFocus = panel.contains(document.activeElement);
  prefs.open = false;
  prefs.loaded = false;
  prefs.error = null;
  prefsText().value = "";
  panel.hidden = true;
  renderPrefs();
  if (hadFocus) $("#prefs-open").focus();
  return true;
}

function bootPrefs(): void {
  $("#prefs-open").addEventListener("click", () => {
    if (prefs.open) closePrefs();
    else openPrefs();
  });
  $("#prefs-close").addEventListener("click", () => void closePrefs());
  $("#prefs-save").addEventListener("click", () => void savePrefs());
  const text = prefsText();
  text.addEventListener("input", () => renderPrefs());
  text.addEventListener("keydown", (e) => {
    if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "s") {
      e.preventDefault();
      void savePrefs();
    }
  });
  $("#prefs-notices").addEventListener("click", (e) => {
    if ((e.target as HTMLElement).closest("[data-prefs-action=name]")) $("#naming-input")?.focus();
  });
  // Leaving or reloading the page with unsaved preferences asks first.
  window.addEventListener("beforeunload", (e) => {
    if (prefsDirty()) e.preventDefault();
  });
}

// ----------------------------------------------------------------- cards

function liveTab(item: Item): Tab | undefined {
  return state.tabs.get(item.tabId);
}

function renderRow(b: Batch, item: Item, idx: number, editable: boolean): HTMLLIElement {
  const tab = liveTab(item);
  const draft = editable ? draftFor(b) : null;
  const selected = draft ? !draft.unticked.has(idx) : item.selected;
  const { host, path } = displayUrl(item.url);
  const outcome = editable ? null : outcomeLabel(item.outcome, item.error);
  const exists = !!tab;

  const title = exists
    ? h("a", { class: "title", href: "#", title: item.url, "data-action": "switch" }, item.title || item.url)
    : h("span", { class: "title gone", title: item.url }, item.title || item.url);

  const badges = h("span", { class: "badges" });
  if (tab?.pinned) badges.append(h("span", { class: "badge" }, "pinned"));
  if (tab?.audible) badges.append(h("span", { class: "badge" }, "audible"));
  if (tab?.discarded) badges.append(h("span", { class: "badge" }, "discarded"));
  if (tab && tab.groupId !== -1 && state.groups.has(tab.groupId)) {
    const g = state.groups.get(tab.groupId)!;
    badges.append(
      h(
        "span",
        { class: "badge group-badge", title: `In group ${g.title || "untitled"}` },
        swatch(g.color),
        g.title || "group",
      ),
    );
  }
  if (outcome) {
    badges.append(h("span", { class: `badge outcome outcome-${item.outcome}`, title: item.error ?? "" }, outcome));
  }

  const age = tab?.createdAt != null ? `opened ${shortAge(tab.createdAt, Date.now())}` : "";
  const ageTitle =
    tab?.createdAt != null
      ? `${new Date(tab.createdAt).toLocaleString()}${tab.createdAtSource === "history" ? " (from history: first visit)" : ""}`
      : "";
  const last = tab?.lastAccessed != null ? `active ${shortAge(tab.lastAccessed, Date.now())}` : "";

  const li = h(
    "li",
    {
      class: `row${selected ? "" : " unselected"}${state.focusedRow.get(b.id) === idx ? " row-focused" : ""}`,
      "data-tab": item.tabId,
      "data-idx": idx,
    },
    editable
      ? h("input", {
          type: "checkbox",
          checked: selected,
          "aria-label": `Include ${item.title || item.url}`,
          "data-action": "toggle",
          tabindex: -1,
        })
      : h("span", { class: "check-spacer" }),
    favicon(item.url),
    h(
      "span",
      { class: "titlecell" },
      title,
      h(
        "span",
        { class: "url", title: item.url },
        h("span", { class: "host" }, host),
        h("span", { class: "path" }, path),
      ),
    ),
    h("span", { class: "age", title: ageTitle }, age),
    h(
      "span",
      { class: "last", title: tab?.lastAccessed != null ? new Date(tab.lastAccessed).toLocaleString() : "" },
      last,
    ),
    badges,
  );
  return li;
}

const MODE_LABELS: Record<Mode, string> = { close: "Close", bookmark: "Bookmark", group: "Group" };

function renderActionEditor(b: Batch): HTMLElement {
  const c = draftFor(b).choice;
  const wrap = h("div", { class: "action-editor" });
  if (!c) {
    wrap.append(h("span", { class: "sentence" }, describeAction(b.action, groupName)));
    return wrap;
  }
  const proposedMode = modeOf(c.proposed);
  wrap.append(
    h(
      "div",
      { class: "segmented", role: "radiogroup", "aria-label": "Action" },
      ...MODES.map((m) =>
        h(
          "button",
          {
            type: "button",
            role: "radio",
            "aria-checked": String(c.mode === m),
            "data-action": `mode-${m}`,
            title: `${MODE_LABELS[m]} (${m[0]})${m === proposedMode ? ": what the agent proposed" : ""}`,
          },
          MODE_LABELS[m],
          m === proposedMode && h("span", { class: "proposed-mark" }, "proposed"),
        ),
      ),
    ),
  );
  switch (c.mode) {
    case "close":
      break;
    case "bookmark":
      wrap.append(
        h("span", { class: "verb" }, "into"),
        folderField(c.folder),
        h(
          "label",
          { class: "toggle" },
          h("input", { type: "checkbox", checked: c.close, "data-action": "bookmark-close" }),
          " close after bookmarking",
        ),
      );
      break;
    case "group": {
      const groupId = proposedGroupId(c);
      if (groupId !== null) {
        const g = state.groups.get(groupId);
        wrap.append(
          h("span", { class: "verb" }, "into the existing group"),
          g ? swatch(g.color) : "",
          h("strong", {}, g ? g.title || "untitled group" : `group ${groupId}`),
        );
        break;
      }
      wrap.append(
        h("span", { class: "verb" }, "as a new group named"),
        h("input", {
          type: "text",
          class: "group-title",
          value: c.groupTitle,
          placeholder: "Group name",
          "aria-label": "Group name",
          "data-action": "group-title",
        }),
        h(
          "div",
          { class: "swatches", role: "radiogroup", "aria-label": "Group colour" },
          ...COLORS.map((col) =>
            h("button", {
              type: "button",
              role: "radio",
              class: `swatch-btn g-${col}`,
              "aria-checked": String((c.groupColor ?? "grey") === col),
              "aria-label": col,
              title: col,
              "data-action": "color",
              "data-color": col,
            }),
          ),
        ),
      );
      break;
    }
  }
  return wrap;
}

/**
 * Switches a pending card's action and redraws only its editor. A field the
 * new mode still needs filled gets the focus; otherwise the switch button
 * (from a click) or the card (from a shortcut) keeps it.
 */
function setMode(b: Batch, mode: Mode, from: "click" | "key"): void {
  const c = draftFor(b).choice;
  const card = cardById(b.id);
  if (!c || !card || b.status !== "pending") return;
  c.mode = mode;
  card.querySelector(".action-editor")?.replaceWith(renderActionEditor(b));
  const problem = choiceProblem(c);
  const field = problem ? card.querySelector<HTMLElement>(`[data-action="${problem.field}"]`) : null;
  if (field) field.focus();
  else if (from === "click") card.querySelector<HTMLElement>(`[data-action="mode-${mode}"]`)?.focus();
  else focusCard(b.id, false);
}

function folderField(value: string): HTMLInputElement {
  return h("input", {
    type: "text",
    class: "folder",
    list: "folder-paths",
    value,
    placeholder: "Other Bookmarks/Folder",
    "aria-label": "Bookmark folder",
    "data-action": "folder",
    spellcheck: "false",
  });
}

function selectedCount(b: Batch): number {
  return tickedCount(b.items, draftFor(b).unticked);
}

function renderPendingCard(b: Batch): HTMLElement {
  const d = draftFor(b);
  const groupLevel = isGroupLevel(b.action);
  const total = b.items.length;
  const sel = selectedCount(b);
  const busy = state.busy.has(b.id);
  const collapsed = state.collapsedPending.has(b.id);
  const rows = h("ol", { class: "rows", hidden: collapsed });
  b.items.forEach((item, i) => rows.append(renderRow(b, item, i, !groupLevel)));
  const note = h("textarea", {
    class: "note",
    rows: 1,
    placeholder: "Note for the agent (optional)",
    "aria-label": "Note for the agent",
    "data-action": "note",
  });
  note.value = d.note;
  const card = h(
    "article",
    { class: `card pending${busy ? " busy" : ""}`, "data-batch": b.id, tabindex: -1 },
    h(
      "header",
      { class: "card-head" },
      h("p", { class: "rationale" }, b.rationale),
      h(
        "span",
        { class: "meta" },
        h("span", { class: "mono" }, b.id),
        ` · ${plural(total, "tab")} · proposed ${shortAge(b.createdAt, Date.now())}`,
        collapsed ? " · rows hidden (e)" : "",
      ),
    ),
    renderActionEditor(b),
    total > 0 ? rows : h("p", { class: "muted empty-rows" }, "No tabs in this group."),
    h(
      "footer",
      { class: "card-foot" },
      note,
      h("button", { type: "button", class: "reject", "data-action": "reject", disabled: busy }, "Reject"),
      h(
        "button",
        {
          type: "button",
          class: "accept primary",
          "data-action": "accept",
          disabled: busy || (!groupLevel && sel === 0),
        },
        groupLevel ? "Accept" : acceptLabel(sel, total),
      ),
    ),
  );
  return card;
}

function renderCompactCard(b: Batch, section: "applied" | "resolved"): HTMLElement {
  const expanded = state.expanded.has(b.id);
  const done = b.items.filter((i) => i.outcome === "done").length;
  const changed = b.items.filter((i) => i.outcome === "skipped_changed").length;
  const canUndo = (b.status === "applied" || b.status === "accepted") && b.undoable;
  const who = byWho(b);
  const when = b.undoneAt ?? b.resolvedAt ?? b.createdAt;
  const countText =
    b.status === "applied" || b.status === "accepted" || b.status === "undone"
      ? done === b.items.length
        ? plural(b.items.length, "tab")
        : `${done} of ${plural(b.items.length, "tab")}`
      : plural(b.items.length, "tab");
  const line = h(
    "div",
    { class: "line" },
    h("button", {
      type: "button",
      class: `disclosure${expanded ? " open" : ""}`,
      "aria-expanded": String(expanded),
      "aria-label": expanded ? "Collapse" : "Expand",
      "data-action": "expand",
    }),
    h("span", { class: `status status-${b.status}` }, statusLabel(b)),
    h("span", { class: "rationale", title: b.rationale }, b.rationale),
    h("span", { class: "sentence" }, describeAction(b.action, groupName)),
    h("span", { class: "count" }, countText),
    changed > 0
      ? h("span", { class: "badge outcome outcome-skipped_changed" }, `${changed} changed since proposed`)
      : "",
    h("span", { class: "who" }, [who, shortAge(when, Date.now())].filter(Boolean).join(" · ")),
    canUndo
      ? h("button", { type: "button", class: "undo", "data-action": "undo", disabled: state.busy.has(b.id) }, "Undo")
      : "",
  );
  const card = h(
    "article",
    { class: `card compact ${section}${expanded ? " expanded" : ""}`, "data-batch": b.id, tabindex: -1 },
    line,
  );
  if (expanded) {
    const details = h("div", { class: "details" });
    if (b.originalAction) {
      details.append(
        h(
          "p",
          { class: "muted small" },
          `Edited before accepting; originally: ${describeAction(b.originalAction, groupName)}`,
        ),
      );
    }
    if (b.note) details.append(h("p", { class: "note-text" }, h("span", { class: "muted" }, "Note: "), b.note));
    const rows = h("ol", { class: "rows" });
    b.items.forEach((item, i) => rows.append(renderRow(b, item, i, false)));
    details.append(rows);
    card.append(details);
  }
  return card;
}

// ------------------------------------------------------------- rendering

const cardCache = new Map<string, { key: string; el: HTMLElement }>();

function cardKey(b: Batch, kind: string): string {
  const live = b.items.map((i) => {
    const t = state.tabs.get(i.tabId);
    return t ? [t.url, t.title, t.pinned, t.audible, t.discarded, t.groupId, t.lastAccessed, t.createdAt] : null;
  });
  const groups = [...state.groups.values()].map((g) => [g.id, g.title, g.color]);
  return JSON.stringify([
    kind,
    b,
    live,
    groups,
    state.expanded.has(b.id),
    state.collapsedPending.has(b.id),
    state.busy.has(b.id),
    Math.floor(Date.now() / 60_000),
  ]);
}

function cardFor(b: Batch, kind: "pending" | "applied" | "resolved"): HTMLElement {
  const key = cardKey(b, kind);
  const cached = cardCache.get(b.id);
  if (cached && cached.key === key) return cached.el;
  // Don't rebuild under someone typing unless the batch itself changed.
  if (cached && cached.el.contains(document.activeElement) && document.activeElement !== cached.el) {
    const prevBatch = JSON.parse(cached.key)[1];
    if (jsonEqual(prevBatch, b)) return cached.el;
  }
  const el = kind === "pending" ? renderPendingCard(b) : renderCompactCard(b, kind);
  cardCache.set(b.id, { key, el });
  return el;
}

/**
 * A section's fixed parts. They are built once and updated in place: the list
 * of cards is reconciled, never rebuilt, so a card someone is typing in is
 * never detached (which would take the focus out of its fields).
 */
interface SectionView {
  heading: HTMLElement;
  label: Text;
  pill: HTMLElement;
  notice: HTMLElement;
  noticeKey: string | null;
  list: HTMLElement;
}

const sectionViews = new Map<string, SectionView>();

function sectionView(id: string, listClass: string): SectionView {
  let v = sectionViews.get(id);
  if (!v) {
    const label = document.createTextNode("");
    const pill = h("span", { class: "count-pill" });
    const heading = h("h2", {}, label, pill);
    const notice = h("div", { class: "notice" });
    const list = h("div", { class: listClass });
    $(`#${id}`).replaceChildren(heading, notice, list);
    v = { heading, label, pill, notice, noticeKey: null, list };
    sectionViews.set(id, v);
  }
  return v;
}

/** Updates a section in place. `notice` is rebuilt only when its key changes. */
function updateSection(
  v: SectionView,
  heading: { text: string; count: number } | null,
  notice: { key: string; build: () => Node } | null,
  cardEls: readonly HTMLElement[],
): void {
  v.heading.hidden = heading === null;
  if (heading) {
    if (v.label.data !== heading.text) v.label.data = heading.text;
    const count = String(heading.count);
    if (v.pill.textContent !== count) v.pill.textContent = count;
  }
  const key = notice?.key ?? null;
  if (v.noticeKey !== key) {
    v.noticeKey = key;
    v.notice.replaceChildren(...(notice ? [notice.build()] : []));
  }
  v.notice.hidden = notice === null;
  syncChildren(v.list, cardEls);
  v.list.hidden = cardEls.length === 0;
}

/** Reorders `parent`'s children to `desired` in place, never moving the one that holds the focus. */
function syncChildren(parent: HTMLElement, desired: readonly HTMLElement[]): void {
  const active = document.activeElement;
  const keep = active ? (desired.find((n) => n.contains(active)) ?? null) : null;
  reconcile(
    [...parent.children] as HTMLElement[],
    desired,
    {
      insertBefore: (node, ref) => parent.insertBefore(node, ref),
      remove: (node) => node.remove(),
    },
    keep,
  );
}

function emptyNotice(...lines: Child[]): HTMLElement {
  return h("div", { class: "empty" }, ...lines.map((l) => (typeof l === "string" ? h("p", {}, l) : l)));
}

function renderSections(): void {
  if (!state.loaded) return;
  const memo = rememberFocus();
  renderSectionsInPlace();
  restoreFocus(memo);
}

function renderSectionsInPlace(): void {
  const s = state.session;
  const pendingView = sectionView("pending", "list");
  const appliedView = sectionView("applied", "list compact-list");
  const resolvedView = sectionView("resolved", "list compact-list");

  if (!s) {
    updateSection(
      pendingView,
      null,
      {
        key: "no-session",
        build: () =>
          emptyNotice("No session yet. Ask your agent to run tab-triage, or wait for proposals to appear here."),
      },
      [],
    );
    updateSection(appliedView, null, null, []);
    updateSection(resolvedView, null, null, []);
    cardCache.clear();
    return;
  }

  const pending = s.batches.filter((b) => b.status === "pending").sort((a, b) => a.createdAt - b.createdAt);
  const applied = s.batches
    .filter((b) => b.mode === "apply")
    .sort((a, b) => b.createdAt - a.createdAt || idNum(b.id) - idNum(a.id));
  const resolved = s.batches
    .filter((b) => b.mode === "propose" && b.status !== "pending")
    .sort((a, b) => (b.resolvedAt ?? b.createdAt) - (a.resolvedAt ?? a.createdAt) || idNum(b.id) - idNum(a.id));

  const seen = new Set<string>();
  const cardsOf = (batches: readonly Batch[], kind: "pending" | "applied" | "resolved") =>
    batches.map((b) => {
      seen.add(b.id);
      return cardFor(b, kind);
    });

  if (s.current) {
    updateSection(
      pendingView,
      { text: "Pending proposals", count: pending.length },
      pending.length === 0
        ? {
            key: `nothing-pending:${s.done}`,
            build: () =>
              emptyNotice(
                "Nothing waiting for review. New proposals from your agent appear here as they arrive.",
                !s.done &&
                  h("p", { class: "muted" }, "When you have finished, press Done (D) so a waiting agent can carry on."),
              ),
          }
        : null,
      cardsOf(pending, "pending"),
    );
  } else {
    const text = `Viewing a past session (${s.title || "Untitled session"}, ${s.id}). It is read-only apart from undo.`;
    updateSection(pendingView, null, { key: `past:${text}`, build: () => emptyNotice(text) }, []);
  }

  updateSection(
    appliedView,
    { text: "Done automatically", count: applied.length },
    applied.length === 0
      ? {
          key: "none",
          build: () => h("p", { class: "empty muted" }, "Nothing was done automatically in this session."),
        }
      : null,
    cardsOf(applied, "applied"),
  );
  updateSection(
    resolvedView,
    { text: "Resolved", count: resolved.length },
    resolved.length === 0
      ? { key: "none", build: () => h("p", { class: "empty muted" }, "No proposals resolved yet.") }
      : null,
    cardsOf(resolved, "resolved"),
  );

  for (const c of cards()) c.classList.toggle("focused", c.dataset.batch === state.focusedCard);
  // oxlint-disable-next-line unicorn/no-useless-spread -- iterate a copy: entries are removed inside the loop
  for (const id of [...cardCache.keys()]) if (!seen.has(id)) cardCache.delete(id);
  // oxlint-disable-next-line unicorn/no-useless-spread -- iterate a copy: entries are removed inside the loop
  for (const id of [...state.drafts.keys()]) {
    const b = s.batches.find((x) => x.id === id);
    if (b && b.status !== "pending") state.drafts.delete(id);
  }
}

/** Which control inside a card had the focus, so a rebuilt card can get it back. */
interface FocusMemo {
  el: HTMLElement;
  batch: string;
  action: string;
  /** Position among the card's controls with the same `data-action` (and `data-color`). */
  nth: number;
  value: string | null;
  selection: { start: number; end: number; direction: "forward" | "backward" | "none" } | null;
}

function sameControls(card: ParentNode, el: HTMLElement): HTMLElement[] {
  let sel = `[data-action="${CSS.escape(el.dataset.action ?? "")}"]`;
  if (el.dataset.color) sel += `[data-color="${CSS.escape(el.dataset.color)}"]`;
  return [...card.querySelectorAll<HTMLElement>(sel)];
}

function isTextControl(el: Element): el is HTMLInputElement | HTMLTextAreaElement {
  return el instanceof HTMLTextAreaElement || (el instanceof HTMLInputElement && el.type === "text");
}

function rememberFocus(): FocusMemo | null {
  const el = document.activeElement;
  if (!(el instanceof HTMLElement) || !el.dataset.action) return null;
  const card = el.closest<HTMLElement>("main .card");
  if (!card?.dataset.batch) return null;
  const text = isTextControl(el);
  return {
    el,
    batch: card.dataset.batch,
    action: el.dataset.action,
    nth: sameControls(card, el).indexOf(el),
    value: text ? el.value : null,
    selection:
      text && el.selectionStart !== null && el.selectionEnd !== null
        ? { start: el.selectionStart, end: el.selectionEnd, direction: el.selectionDirection ?? "none" }
        : null,
  };
}

/**
 * After a render: if the focused control was replaced (its card was rebuilt),
 * focuses the same control in the new card with the same text and selection.
 * Does nothing when the focus stayed, or moved somewhere on purpose.
 */
function restoreFocus(m: FocusMemo | null): void {
  if (!m || document.activeElement === m.el) return;
  if (document.activeElement && document.activeElement !== document.body) return;
  let target: HTMLElement | null = m.el.isConnected ? m.el : null;
  if (!target) {
    const card = cardById(m.batch);
    const candidates = card ? sameControls(card, m.el) : [];
    target = candidates[m.nth] ?? candidates[0] ?? null;
  }
  if (!target) return;
  if (m.value !== null && isTextControl(target) && target.value !== m.value) target.value = m.value;
  target.focus({ preventScroll: true });
  if (m.selection && isTextControl(target)) {
    target.setSelectionRange(m.selection.start, m.selection.end, m.selection.direction);
  }
}

function idNum(id: string): number {
  return Number.parseInt(id.slice(1), 10) || 0;
}

function render(): void {
  renderHeader();
  renderNaming();
  renderPrefs();
  const active = document.activeElement;
  renderSections();
  applyFocus(active);
}

// ----------------------------------------------------------------- focus

function cards(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>("main .card")];
}
function cardById(id: string | null): HTMLElement | null {
  return id ? document.querySelector<HTMLElement>(`main .card[data-batch="${CSS.escape(id)}"]`) : null;
}
function batchById(id: string | null): Batch | undefined {
  return id ? state.session?.batches.find((b) => b.id === id) : undefined;
}

function applyFocus(previouslyActive: Element | null = null): void {
  const all = cards();
  if (state.focusedCard && !cardById(state.focusedCard)) state.focusedCard = null;
  if (!state.focusedCard && all.length > 0) state.focusedCard = all[0]!.dataset.batch ?? null;
  for (const c of all) c.classList.toggle("focused", c.dataset.batch === state.focusedCard);
  const el = cardById(state.focusedCard);
  const active = document.activeElement;
  const typing =
    active instanceof HTMLInputElement || active instanceof HTMLSelectElement || active instanceof HTMLTextAreaElement;
  if (
    el &&
    !typing &&
    (active === document.body ||
      active === null ||
      active?.classList.contains("card") ||
      previouslyActive?.classList.contains("card"))
  ) {
    el.focus({ preventScroll: true });
  }
  updateRowFocus();
}

function focusCard(id: string | null, scroll = true): void {
  state.focusedCard = id;
  for (const c of cards()) c.classList.toggle("focused", c.dataset.batch === id);
  const el = cardById(id);
  if (el) {
    el.focus({ preventScroll: true });
    if (scroll) el.scrollIntoView({ block: "nearest" });
  }
  updateRowFocus();
}

function moveCard(delta: number): void {
  const all = cards();
  if (all.length === 0) return;
  const i = all.findIndex((c) => c.dataset.batch === state.focusedCard);
  const next = all[Math.max(0, Math.min(all.length - 1, i === -1 ? 0 : i + delta))]!;
  focusCard(next.dataset.batch ?? null);
}

function updateRowFocus(): void {
  for (const r of document.querySelectorAll(".row-focused")) r.classList.remove("row-focused");
  const el = cardById(state.focusedCard);
  if (!el || !state.focusedCard) return;
  const idx = state.focusedRow.get(state.focusedCard);
  if (idx === undefined) return;
  const row = el.querySelector<HTMLElement>(`.row[data-idx="${idx}"]`);
  if (row) {
    row.classList.add("row-focused");
    row.scrollIntoView({ block: "nearest" });
  }
}

function moveRow(delta: number): void {
  const id = state.focusedCard;
  const b = batchById(id);
  const el = cardById(id);
  if (!b || !el || !id) return;
  if (el.classList.contains("compact") && !state.expanded.has(id)) {
    toggleExpand(id);
  }
  const n = b.items.length;
  if (n === 0) return;
  const cur = state.focusedRow.get(id);
  const next = cur === undefined ? (delta > 0 ? 0 : n - 1) : Math.max(0, Math.min(n - 1, cur + delta));
  state.focusedRow.set(id, next);
  updateRowFocus();
}

// --------------------------------------------------------------- actions

function updatePendingFooter(b: Batch): void {
  const el = cardById(b.id);
  if (!el) return;
  const btn = el.querySelector<HTMLButtonElement>("button.accept");
  if (btn && !isGroupLevel(b.action)) {
    const sel = selectedCount(b);
    btn.textContent = acceptLabel(sel, b.items.length);
    btn.disabled = state.busy.has(b.id) || sel === 0;
  }
}

function toggleRow(b: Batch, idx: number): void {
  if (b.status !== "pending" || isGroupLevel(b.action)) return;
  const item = b.items[idx];
  if (!item) return;
  const d = draftFor(b);
  if (d.unticked.has(idx)) d.unticked.delete(idx);
  else d.unticked.add(idx);
  const row = cardById(b.id)?.querySelector<HTMLElement>(`.row[data-idx="${idx}"]`);
  if (row) {
    const on = !d.unticked.has(idx);
    row.classList.toggle("unselected", !on);
    const cb = row.querySelector<HTMLInputElement>("input[type=checkbox]");
    if (cb) cb.checked = on;
  }
  updatePendingFooter(b);
}

function toggleExpand(id: string): void {
  const b = batchById(id);
  if (!b) return;
  if (b.status === "pending") {
    if (state.collapsedPending.has(id)) state.collapsedPending.delete(id);
    else state.collapsedPending.add(id);
  } else if (state.expanded.has(id)) state.expanded.delete(id);
  else state.expanded.add(id);
  renderSections();
  focusCard(id, false);
}

function nextPendingAfter(id: string): string | null {
  const ids = [...document.querySelectorAll<HTMLElement>("#pending .card")].map((c) => c.dataset.batch!);
  const i = ids.indexOf(id);
  if (i === -1) return null;
  return ids[i + 1] ?? ids[i - 1] ?? null;
}

async function resolve(b: Batch, decision: "accept" | "reject"): Promise<void> {
  if (b.status !== "pending" || state.busy.has(b.id)) return;
  const d = draftFor(b);
  const params: Record<string, unknown> = { batchId: b.id, decision };
  const excluded = excludedTabIds(b.items, d.unticked);
  if (excluded.length > 0) params.excludeTabIds = excluded;
  if (d.note.trim()) params.note = d.note.trim();
  if (decision === "accept") {
    const problem = d.choice ? choiceProblem(d.choice) : null;
    if (problem) {
      toast(problem.message);
      cardById(b.id)?.querySelector<HTMLElement>(`[data-action="${problem.field}"]`)?.focus();
      return;
    }
    const a = draftAction(b);
    if (!jsonEqual(a, b.action)) params.action = a;
    if (!isGroupLevel(b.action) && selectedCount(b) === 0) {
      toast("Every tab is unticked; reject instead, or tick some tabs.");
      return;
    }
  }
  const next = nextPendingAfter(b.id);
  state.busy.add(b.id);
  renderSections();
  try {
    const res = await rpc<Batch>("batch.resolve", params);
    state.focusedCard = next;
    if (decision === "accept") {
      const skipped = res.items.filter((i) => i.outcome === "skipped_changed" || i.outcome === "skipped_gone").length;
      const errors = res.items.filter((i) => i.outcome === "error").length;
      if (errors)
        toast(`${plural(errors, "tab")} failed: ${res.items.find((i) => i.outcome === "error")?.error ?? ""}`);
      else if (skipped) toast(`Accepted; ${plural(skipped, "tab")} skipped because it changed or closed.`, "info");
    }
  } catch (e) {
    toast((e as Error).message);
  } finally {
    state.busy.delete(b.id);
    await refresh();
    // Someone may have started typing elsewhere while this was in flight.
    if (state.focusedCard && !isTyping(document.activeElement)) focusCard(state.focusedCard);
  }
}

async function undo(b: Batch): Promise<void> {
  if (state.busy.has(b.id)) return;
  if (!((b.status === "applied" || b.status === "accepted") && b.undoable)) return;
  state.busy.add(b.id);
  try {
    await rpc<Batch>("batch.undo", { batchId: b.id });
    toast(`Undid ${b.id}`, "info");
  } catch (e) {
    toast((e as Error).message);
  } finally {
    state.busy.delete(b.id);
    await refresh();
  }
}

async function undoSession(): Promise<void> {
  const s = state.session;
  if (!s) return;
  const n = s.batches.filter((b) => (b.status === "applied" || b.status === "accepted") && b.undoable).length;
  if (n === 0) return;
  if (!confirm(`Undo ${plural(n, "batch", "batches")} in ${s.title || s.id}, newest first?`)) return;
  try {
    await rpc<Session>("session.undo", { sessionId: s.id });
    toast(`Undid ${plural(n, "batch", "batches")}`, "info");
  } catch (e) {
    toast((e as Error).message);
  }
  await refresh();
}

async function markDone(): Promise<void> {
  const s = state.session;
  if (!s || !s.current || s.done) return;
  try {
    await rpc<Session>("session.done", { sessionId: s.id });
    toast("Marked done. A waiting agent will carry on.", "info");
  } catch (e) {
    toast((e as Error).message);
  }
  await refresh();
}

async function switchToTab(tabId: number): Promise<void> {
  try {
    const tab = await chrome.tabs.update(tabId, { active: true });
    if (tab?.windowId !== undefined) await chrome.windows.update(tab.windowId, { focused: true });
  } catch (e) {
    toast(`Could not switch to the tab: ${(e as Error).message}`);
  }
}

// ---------------------------------------------------------------- events

function onMainClick(e: MouseEvent): void {
  const target = e.target as HTMLElement;
  const card = target.closest<HTMLElement>(".card");
  if (!card) return;
  const id = card.dataset.batch!;
  const b = batchById(id);
  if (!b) return;
  if (state.focusedCard !== id) {
    state.focusedCard = id;
    for (const c of cards()) c.classList.toggle("focused", c.dataset.batch === id);
  }
  const actionEl = target.closest<HTMLElement>("[data-action]");
  const row = target.closest<HTMLElement>(".row");
  if (row) {
    state.focusedRow.set(id, Number(row.dataset.idx));
    updateRowFocus();
  }
  const action = actionEl?.dataset.action;
  switch (action) {
    case "switch":
      e.preventDefault();
      if (row) void switchToTab(Number(row.dataset.tab));
      return;
    case "toggle":
      e.preventDefault();
      if (row) setTimeout(() => toggleRow(b, Number(row.dataset.idx)), 0);
      return;
    case "accept":
      void resolve(b, "accept");
      return;
    case "reject":
      void resolve(b, "reject");
      return;
    case "undo":
      void undo(b);
      return;
    case "expand":
      toggleExpand(id);
      return;
    case "mode-close":
    case "mode-bookmark":
    case "mode-group":
      setMode(b, action.slice("mode-".length) as Mode, "click");
      return;
    case "color": {
      const choice = draftFor(b).choice;
      const c = actionEl!.dataset.color as Color;
      if (choice) choice.groupColor = c;
      for (const btn of card.querySelectorAll<HTMLElement>(".swatch-btn")) {
        btn.setAttribute("aria-checked", String(btn.dataset.color === c));
      }
      return;
    }
  }
  if (card.classList.contains("compact") && target.closest(".line") && !actionEl) toggleExpand(id);
}

function onMainInput(e: Event): void {
  const target = e.target as HTMLInputElement | HTMLTextAreaElement;
  const card = target.closest<HTMLElement>(".card");
  if (!card) return;
  const b = batchById(card.dataset.batch!);
  if (!b || b.status !== "pending") return;
  const d = draftFor(b);
  const c = d.choice;
  switch (target.dataset.action) {
    case "note":
      d.note = target.value;
      break;
    case "folder":
      if (c) c.folder = target.value;
      break;
    case "bookmark-close":
      if (c) c.close = (target as HTMLInputElement).checked;
      break;
    case "group-title":
      if (c) c.groupTitle = target.value;
      break;
  }
}

function isTyping(el: EventTarget | null): boolean {
  if (!(el instanceof HTMLElement)) return false;
  if (el.isContentEditable) return true;
  if (el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement) return true;
  if (el instanceof HTMLInputElement) return !["checkbox", "radio", "button", "submit"].includes(el.type);
  return false;
}

function onKeyDown(e: KeyboardEvent): void {
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  const legend = $("#legend");
  if (isTyping(e.target)) {
    const target = e.target as HTMLElement;
    // Enter leaves the note like Escape (Shift+Enter is a new line); the note
    // stays in the draft and goes with whichever decision follows.
    const leaveNote = e.key === "Enter" && !e.shiftKey && !e.isComposing && target.dataset.action === "note";
    if (e.key === "Escape" || leaveNote) {
      target.blur();
      const card = target.closest<HTMLElement>(".card");
      if (card) focusCard(card.dataset.batch ?? null, false);
      e.preventDefault();
    }
    return;
  }
  // A focused button or link answers Enter and Space itself.
  if ((e.key === "Enter" || e.key === " ") && (e.target as Element).closest?.("button, a")) {
    return;
  }
  const b = batchById(state.focusedCard);
  const key = e.key;
  let handled = true;
  switch (key) {
    case "j":
    case "ArrowDown":
      moveCard(1);
      break;
    case "k":
    case "ArrowUp":
      moveCard(-1);
      break;
    case "J":
      moveRow(1);
      break;
    case "K":
      moveRow(-1);
      break;
    case "x":
      if (b && state.focusedCard) {
        const idx = state.focusedRow.get(state.focusedCard) ?? 0;
        if (!state.focusedRow.has(state.focusedCard)) {
          state.focusedRow.set(state.focusedCard, 0);
          updateRowFocus();
        }
        toggleRow(b, idx);
      }
      break;
    case "a":
      if (b) void resolve(b, "accept");
      break;
    case "r":
      if (b) void resolve(b, "reject");
      break;
    case "n": {
      const note = cardById(state.focusedCard)?.querySelector<HTMLTextAreaElement>('[data-action="note"]');
      if (note) {
        note.focus();
        note.setSelectionRange(note.value.length, note.value.length);
      }
      break;
    }
    case "u":
      if (b) void undo(b);
      break;
    case "e":
      if (state.focusedCard) toggleExpand(state.focusedCard);
      break;
    case "o":
    case "Enter": {
      if (!b || !state.focusedCard) {
        handled = false;
        break;
      }
      const idx = state.focusedRow.get(state.focusedCard);
      const item = idx !== undefined ? b.items[idx] : undefined;
      if (item && state.tabs.has(item.tabId)) void switchToTab(item.tabId);
      else handled = false;
      break;
    }
    case "c":
    case "b":
    case "g": {
      const mode: Mode = key === "c" ? "close" : key === "b" ? "bookmark" : "group";
      if (b?.status === "pending" && draftFor(b).choice) setMode(b, mode, "key");
      else handled = false;
      break;
    }
    case "D":
      void markDone();
      break;
    case "?":
      legend.hidden = !legend.hidden;
      break;
    case "p":
      if (prefs.open) closePrefs();
      else openPrefs();
      break;
    case "Escape":
      if (!legend.hidden) legend.hidden = true;
      else if (prefs.open) closePrefs();
      else handled = false;
      break;
    default:
      handled = false;
  }
  if (handled) e.preventDefault();
}

// ------------------------------------------------------------------ boot

function boot(): void {
  const main = $("main");
  main.addEventListener("click", onMainClick);
  main.addEventListener("input", onMainInput);
  main.addEventListener("change", onMainInput);
  main.addEventListener("focusin", (e) => {
    const card = (e.target as HTMLElement).closest<HTMLElement>(".card");
    const id = card?.dataset.batch;
    if (!id || id === state.focusedCard) return;
    state.focusedCard = id;
    for (const c of cards()) c.classList.toggle("focused", c.dataset.batch === id);
    updateRowFocus();
  });
  document.addEventListener("keydown", onKeyDown);

  $("#instance-name").addEventListener("click", (e) => {
    if ((e.target as HTMLElement).closest("button.instance-name")) startRename();
  });
  $("#done").addEventListener("click", () => void markDone());
  bootPrefs();
  $("#undo-session").addEventListener("click", () => void undoSession());
  $("#help").addEventListener("click", () => {
    const l = $("#legend");
    l.hidden = !l.hidden;
  });
  $("#legend-close").addEventListener("click", () => ($("#legend").hidden = true));
  $<HTMLSelectElement>("#session-picker").addEventListener("change", (e) => {
    const v = (e.target as HTMLSelectElement).value;
    const picked = state.sessions.find((s) => s.id === v);
    state.pickedSessionId = picked && !picked.current ? v : null;
    state.focusedCard = null;
    void refresh();
  });

  chrome.storage.onChanged.addListener((changes, area) => {
    if (area !== "local") return;
    const keys = Object.keys(changes);
    if (keys.some((k) => k === "sessions" || k.startsWith("batches:"))) scheduleRefresh();
    else if (keys.some((k) => k === "instance" || k === "connection")) {
      void loadHeaderState().then(() => {
        renderHeader();
        renderNaming();
        renderPrefs();
        // Named or connected since the panel opened: load what could not be loaded then.
        if (prefs.open && !prefs.loaded) void loadPrefs();
      });
    }
  });
  const tabsChanged = () => scheduleTabs();
  chrome.tabs.onCreated.addListener(tabsChanged);
  chrome.tabs.onRemoved.addListener(tabsChanged);
  chrome.tabs.onUpdated.addListener((_id, info) => {
    if (
      info.url ||
      info.title ||
      info.status ||
      info.pinned !== undefined ||
      info.audible !== undefined ||
      info.discarded !== undefined ||
      info.groupId !== undefined
    ) {
      tabsChanged();
    }
  });
  chrome.tabs.onActivated.addListener(tabsChanged);
  if (chrome.tabGroups) {
    chrome.tabGroups.onUpdated.addListener(tabsChanged);
    chrome.tabGroups.onRemoved.addListener(tabsChanged);
  }
  for (const ev of [
    chrome.bookmarks.onCreated,
    chrome.bookmarks.onRemoved,
    chrome.bookmarks.onChanged,
    chrome.bookmarks.onMoved,
  ]) {
    (ev as chrome.events.Event<() => void>).addListener(scheduleFolders);
  }
  // Relative times and 24 h expiry.
  setInterval(() => scheduleRefresh(0), 60_000);

  void refresh();
  void refreshTabs();
  void refreshFolders();
}

boot();
