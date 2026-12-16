# tab-triage protocol

The contract between the three parts of tab-triage. The Rust side
(`src/`) and the extension (`extension/src/`) are written against this file;
change it first, then both sides.

```
agent ──runs──▶ tab-triage CLI ──unix socket──▶ native host ──native messaging──▶ extension
                 (Rust)            (NDJSON)       (same Rust binary,   (length-prefixed     (MV3 service worker
                                                   spawned by browser)  JSON)                + review page)
```

- One **instance** = one extension install in one browser profile.
- Each instance's service worker calls `chrome.runtime.connectNative`, which
  makes the browser spawn one **native host** process. The host opens one unix
  socket. The CLI finds instances by listing sockets.
- All state (sessions, batches, journal, ledger) lives in the extension's
  `chrome.storage.local`. The host is a relay and holds nothing durable. The
  review page works with no CLI and no agent running.

## Identity

| Thing | Value |
| --- | --- |
| Extension ID (fixed by `key` in the manifest) | `ihmponcgnbngijahkglpbjdnlcgjiaah` |
| Native host name | `ca.jonfk.tab_triage` |
| Allowed origin | `chrome-extension://ihmponcgnbngijahkglpbjdnlcgjiaah/` |
| Socket directory | `~/.local/state/tab-triage/run/` (mode `0700`) |
| Socket file | `<host pid>.sock` (mode `0600`) |
| Unpacked extension directory | `~/.local/share/tab-triage/extension/` |
| Context files | `~/.config/tab-triage/AGENTS.md`, `~/.config/tab-triage/<instance>/AGENTS.md`, `~/.config/tab-triage/<instance>/MEMORY.md` |

The browser starts the host as `<binary> chrome-extension://<id>/ [...]`.
The binary runs as the native host when its first argument starts with
`chrome-extension://`, and as the CLI otherwise.

## Framing

**Native messaging (host ⇄ extension).** Standard Chrome framing: a 4-byte
length in native byte order, then that many bytes of UTF-8 JSON. Host → browser
messages must stay under 1 MB; browser → host may be up to 64 MiB. All large
payloads (snapshots, page text) flow browser → host, so no chunking is needed.
The host must never write anything else to stdout; diagnostics go to stderr.

**Socket (CLI ⇄ host).** One request per connection. The CLI writes one line of
JSON, the host writes one line of JSON back and closes. No timeout on the host
side: `wait` requests are held open for minutes.

## Messages

Request (CLI → host → extension): `{"id": <number>, "method": "<name>", "params": {…}}`

Response: `{"id": <number>, "result": <any>}` or
`{"id": <number>, "error": {"code": "<code>", "message": "<text>"}}`

The CLI may send any `id`; the host rewrites ids on the native channel so that
concurrent clients don't collide, and restores the client's id in the reply.

Events have no `id`:

- extension → host, once per connection, first message:
  `{"event": "hello", "instanceId": "<uuid>", "name": "<name or null>", "extensionVersion": "0.1.0", "email": "<signed-in email or null>", "userAgent": "<navigator.userAgent>"}`
- host → extension, in reply:
  `{"event": "welcome", "hostVersion": "0.1.0", "browser": "Google Chrome", "profileName": "<detected or null>", "profileCandidates": ["work", "personal"], "suggestedName": "work", "reload": false, "diskVersion": "0.1.0"}`
  - `profileName` is set when the host could tell which profile it runs in.
    The extension uses it as the default instance name when none is stored.
  - `suggestedName` is the slug of `profileName`, made unique among the
    instances connected right now: if another instance already has that name
    the browser is appended (`personal-brave`), then a number. Null when
    `profileName` is null. Two instances must not share a name, because the
    name addresses the instance and names its context directory.
  - `profileCandidates` is every profile name of that browser; the review page
    offers them when `profileName` is null and no name is stored.
  - `diskVersion` is the version in the unpacked extension's manifest on disk
    (null if unreadable). `reload: true` means it differs from the running
    extension's version; the extension then calls `chrome.runtime.reload()`,
    once per `diskVersion` (it remembers the last one it reloaded for), so an
    extension loaded from some other directory cannot loop.
  - The host may send `welcome` again on the same connection. Right after the
    extension is first loaded the browser has not yet written the files that
    profile detection reads, so the host retries for about a minute and sends
    a second `welcome` once `profileName` is known. The extension handles each
    `welcome` the same way.
- extension → host, whenever the instance name changes:
  `{"event": "renamed", "name": "<name>"}`

### Error codes

`unknown_method`, `invalid_params`, `not_found` (tab, batch, session, group),
`not_loaded` (content of an unloaded tab without `load`), `stale` (a submitted
batch names a tab that is not what the caller last saw), `not_pending`
(resolving a batch that isn't pending), `unsupported` (browser lacks the API,
e.g. tab groups), `extension_disconnected` (host-generated), `internal`.

## Methods

`whoami` is answered by the host (`extension_disconnected` until the extension
has said `hello`). Everything else is relayed to the extension.

The review page calls the same methods through `chrome.runtime.sendMessage`;
its calls are attributed to the user, and it alone may call `session.done`.

### `whoami` → Instance

```json
{"instanceId": "…", "name": "work", "browser": "Google Chrome", "profileName": "work",
 "extensionVersion": "0.1.0", "hostVersion": "0.1.0", "pid": 1234}
```

### `instance.rename` `{name}` → `{name}`

Name is slugged by the extension: lowercase, `[a-z0-9-]`, other runs → `-`.

### `snapshot` `{}` → Snapshot

```json
{
  "capturedAt": 1797430000000,
  "browserRun": "<random id, new each time the browser starts>",
  "windows": [{"id": 1, "focused": true, "state": "normal", "type": "normal", "incognito": false, "tabCount": 120}],
  "groups": [{"id": 12, "windowId": 1, "title": "Terraform", "color": "blue", "collapsed": false, "tabCount": 9}],
  "tabs": [Tab],
  "duplicates": [[101, 205, 310]],
  "session": SessionSummary | null
}
```

Tab, window and group ids are only unique within one browser run, and a tab
can navigate between a snapshot and an action. `browserRun` plus each tab's
`url` are what `batch.submit`'s `expect` checks against.

`duplicates` lists sets of tab ids whose URLs are equal after dropping the
`#fragment`. `session` is the current session, if any. The extension's own
pages (the review page) are left out.

**Tab**

```json
{
  "id": 101, "windowId": 1, "index": 4, "groupId": 12,
  "url": "https://…", "title": "…",
  "pinned": false, "active": false, "audible": false, "muted": false,
  "discarded": true, "frozen": false, "incognito": false, "status": "unloaded",
  "lastAccessed": 1797000000000,
  "openerTabId": 77,
  "createdAt": 1796000000000, "createdAtSource": "ledger",
  "openedFromUrl": "https://…", "openedFromTitle": "…",
  "activations": 3,
  "firstVisit": 1795000000000, "visitCount": 5
}
```

- `groupId` is `-1` when ungrouped. All times are epoch milliseconds; a field
  the browser can't supply is `null`.
- `createdAtSource` is `"ledger"` (the extension saw the tab being created),
  `"history"` (back-filled from the earliest history visit of the URL), or
  `null`.
- `openedFromUrl`/`openedFromTitle` are recorded at creation from the opener
  tab, so they survive the opener closing.
- `activations` counts how often the tab became active since the ledger began.

### `bookmarks` `{foldersOnly?: boolean}` → BookmarkNode[]

The tree from `chrome.bookmarks.getTree()`, roots unwrapped.
`{"id": "5", "title": "JIRA", "path": "Other Bookmarks/JIRA", "urlCount": 5, "children": [...]}`;
URL nodes (`{"id","title","url"}`) are included unless `foldersOnly`.

### `content` `{tabId, maxChars?: number = 4000, load?: boolean = false}` → Content

```json
{"tabId": 101, "url": "…", "title": "…", "text": "…", "totalChars": 18234, "truncated": true, "loaded": false}
```

Text is `document.body.innerText` with runs of blank lines collapsed. For a
discarded or never-loaded tab: with `load: false` → error `not_loaded`; with
`load: true` the extension reloads the tab in the background, waits for it to
finish loading (30 s cap), then reads it, and `loaded` is `true`. The tab stays
loaded afterwards. Pages the browser forbids scripting on (`chrome://`, the Web
Store, other extensions) → error `unsupported`.

### Sessions

A session groups every batch from one triage run.

- `session.start` `{title?: string}` → Session. Marks every `pending` batch of
  every earlier session `expired`, and ends the previous session.
- `session.list` `{}` → SessionSummary[] (newest first).
- `session.show` `{sessionId?: string}` → Session (default: current). `not_found` if none.
- `session.undo` `{sessionId?: string}` → Session. Undoes every undoable batch, newest first.
- `session.done` `{}` → Session. Review page only (`unknown_method` for the
  agent): the user pressed Done. Submitting new proposals clears `done`.

**SessionSummary** `{"id": "s3", "title": "…", "createdAt": …, "endedAt": … | null, "current": true, "counts": {"applied": 4, "pending": 2, "accepted": 1, "rejected": 1, "expired": 0, "withdrawn": 0, "undone": 0}}`

**Session** = SessionSummary + `"batches": [Batch]` + `"done": boolean` (the
user pressed Done on the review page).

Session ids are `s<n>` and batch ids `b<n>`, counters kept in storage, never reused.

### Batches

A batch is one action applied to a set of tabs, with a rationale.

**BatchInput** (from the agent)

```json
{"rationale": "9 tabs from the finished Terraform migration", "action": Action, "tabs": [101, 102]}
```

`tabs` is omitted for the group-level actions (`update_group`, `move_group`).
Their stored items are the group's tabs at submit time, for display; they all
share one outcome.

**Action** — tagged by `type`:

| type | fields | effect |
| --- | --- | --- |
| `close` | | close the tabs |
| `bookmark` | `folder: string` (path, e.g. `"Other Bookmarks/JIRA"`), `close?: boolean` | bookmark each tab into the folder, creating missing folders; with `close`, then close them |
| `group` | `groupId: number` **or** `title: string, color?: Color, windowId?: number` | add tabs to an existing group, or create a group (in `windowId`, default: the first tab's window) and add them |
| `ungroup` | | remove the tabs from their groups |
| `update_group` | `groupId`, any of `title`, `color`, `collapsed` | change a group |
| `move` | `index: number`, `windowId?: number` | move the tabs to `index` (`-1` = end), optionally in another window |
| `move_group` | `groupId`, `index: number`, `windowId?: number` | move a whole group |

`Color` is one of `grey blue red yellow green pink purple cyan orange`.

Bookmark folder paths: the first segment is matched case-insensitively against
the bookmark roots (`Bookmarks Bar`/`Bookmarks`, `Other Bookmarks`, `Mobile
Bookmarks`); if it matches none, the whole path is created under
`Other Bookmarks`. A URL the folder already holds is not bookmarked twice; the
item is `done` with nothing to undo.

A pinned tab cannot join a group; its item gets outcome `error`.

**Batch** (stored)

```json
{
  "id": "b7", "sessionId": "s3",
  "mode": "apply" | "propose",
  "status": "applied" | "pending" | "accepted" | "rejected" | "expired" | "withdrawn" | "undone",
  "rationale": "…",
  "action": Action,
  "originalAction": Action | null,
  "items": [Item],
  "note": "…" | null,
  "resolvedBy": "user" | "agent" | null,
  "createdAt": …, "resolvedAt": … | null, "undoneAt": … | null,
  "undoable": true
}
```

- `mode: "apply"` batches are executed immediately and get status `applied`.
- `mode: "propose"` batches start `pending`. Accepting executes them
  (`accepted`); `originalAction` is set when the user edited the action first.
- `resolvedBy` is `"agent"` for apply-mode batches and for proposals resolved
  through `batch.resolve`; `"user"` for proposals resolved on the review page.
- `expiredReason` (`"new_session" | "browser_restart" | "timeout"`) is present on expired batches.
- `undoable` is false when nothing was executed, after an undo, and after a
  browser restart for actions whose undo depends on tab or group ids.

**Item** — one per tab, captured when the batch is submitted:

```json
{"tabId": 101, "url": "…", "title": "…", "favIconUrl": "…" | null, "windowId": 1, "index": 4, "groupId": 12,
 "selected": true,
 "outcome": null | "done" | "skipped_gone" | "skipped_changed" | "skipped_unselected" | "error",
 "error": "…" | null}
```

At execution time each item is re-checked: tab missing → `skipped_gone`; tab's
URL differs from the captured `url` → `skipped_changed`; otherwise the action
runs. Unselected items → `skipped_unselected`. Undo data is stored with the
item but is not part of the wire format.

When the browser replaces a tab's id (`chrome.tabs.onReplaced`, which can
happen when a tab is discarded), the new id is written into the ledger and into
the items of every batch that is still pending or undoable.

Methods:

- `batch.submit` `{mode: "apply" | "propose", batches: [BatchInput], expect?: {browserRun?: string, urls?: {"<tabId>": "<url>"}}}` → Batch[].
  Uses the current session, creating one (untitled) if none exists. A batch
  naming a tab id that doesn't exist fails the whole call with `not_found`
  before anything is executed.

  `expect` is what the caller last saw. If `browserRun` differs from the
  current run, or any tab named in a batch has an entry in `urls` that differs
  from its current URL (fragments ignored), the whole call fails with `stale`
  before anything is executed, and the message lists the tabs. The CLI fills
  `expect` from the last snapshot it printed for that instance, so an agent
  acting on an old snapshot cannot close a tab the user has since reused.
- `batch.list` `{sessionId?: string, status?: string}` → Batch[].
- `batch.resolve` `{batchId, decision: "accept" | "reject", excludeTabIds?: number[], note?: string, action?: Action}` → Batch.
  The same code path as the review page buttons, with `resolvedBy: "agent"`.
  `action`, when present, replaces the batch's action before executing.
  `not_pending` if the batch isn't pending.
- `batch.withdraw` `{batchId}` → Batch. Agent retracts a pending proposal.
- `batch.undo` `{batchId}` → Batch. Reverses an `applied` or `accepted` batch;
  `invalid_params` if it is not undoable.

### `wait` `{timeoutMs?: number = 600000}` → `{"reason": "done" | "all_resolved" | "timeout", "session": Session}`

Resolves when the user presses Done on the review page, when no batch of the
current session is `pending` any more, or at the timeout. If nothing is pending
when called, resolves at once with `all_resolved` (or `done` if the user had
already pressed Done). `not_found` when there is no session.

### `review.open` `{}` → `{"tabId": number}`

Opens the review page (`review.html`) in a tab, or focuses it if open.

## Expiry of pending proposals

A `pending` batch becomes `expired` when:

- a new session starts (`new_session`);
- the browser restarts (`browser_restart`): on `chrome.runtime.onStartup`, or,
  since that event is not delivered in every launch mode, when the worker finds
  that no tab id it knew is still alive;
- it is older than 24 hours — checked on a `chrome.alarms` tick and on every read (`timeout`).

## Undo

| Action | Undo |
| --- | --- |
| `close` | recreate each tab (same URL, window, index, pinned state, inactive), put it back in its group — recreating the group with its old title and color if it no longer exists — and discard it so it doesn't load until visited |
| `bookmark` | remove the created bookmarks; remove folders the action created if they are empty; reopen tabs if `close` was set |
| `group` | return each tab to its previous group, or ungroup it, and to its previous index |
| `ungroup` | put each tab back in its previous group (recreated if gone) |
| `update_group` | restore the previous title, color, collapsed |
| `move`, `move_group` | move back to the previous window and index (and group) |

Undo of `close` and `bookmark` survives a browser restart; the others depend on
tab and group ids and are best-effort (`undoable` becomes `false` after a
restart for those).
