# tab-triage protocol

The contract between the three parts of tab-triage. The Rust side
(`src/`) and the extension (`extension/src/`) are written against this file;
change it first, then both sides.

```
agent ──runs──▶ tab-triage CLI ──unix socket──▶ daemon ◀──WebSocket, 127.0.0.1──── extension
                 (Rust)            (NDJSON)      (same Rust binary,  (JSON text frames)  (MV3 service worker
                                                  started by the CLI)                     + review page, one per profile)
```

- One **instance** = one extension install in one browser profile.
- One **daemon** serves every instance. The CLI starts it on first use; the
  browser never starts a program. Each instance's service worker connects out
  to the daemon over WebSocket and retries while no daemon is listening.
- All state (sessions, batches, journal, ledger) lives in the extension's
  `chrome.storage.local`. The daemon is a relay and holds nothing durable. The
  review page works with no CLI, no daemon and no agent running.
- The daemon reads no browser files. An instance is identified by what its
  extension says: a random `instanceId` and the name the user typed.

## Identity

| Thing | Value |
| --- | --- |
| Extension ID (fixed by `key` in the manifest) | `ihmponcgnbngijahkglpbjdnlcgjiaah` |
| Allowed WebSocket origin | `chrome-extension://ihmponcgnbngijahkglpbjdnlcgjiaah` |
| Unpacked extension directory | `~/.local/share/tab-triage/extension/` |
| Pairing file | `~/.local/share/tab-triage/extension/pairing.json` (mode `0600`) |
| Default port | `47821`, on `127.0.0.1` only |
| WebSocket URL | `ws://127.0.0.1:<port>/link` |
| State directory | `~/.local/state/tab-triage/` |
| Daemon socket | `~/.local/state/tab-triage/run/daemon.sock` (mode `0600`, directory `0700`) |
| Daemon log | `~/.local/state/tab-triage/daemon.log` |
| Context files | `~/.config/tab-triage/AGENTS.md`, `~/.config/tab-triage/<instance>/AGENTS.md`, `~/.config/tab-triage/<instance>/MEMORY.md` |

## Pairing file

```json
{"port": 47821, "secret": "<64 hex chars: 32 random bytes>"}
```

`tab-triage setup` writes it into the unpacked extension directory, the one
place both sides can read: the daemon as a file, the extension with
`fetch(chrome.runtime.getURL("pairing.json"), {cache: "no-store"})`. It is not
a web-accessible resource, so pages cannot read it. `setup` keeps an existing
secret and port; `setup --port <n>` changes the port. The extension reads the
file before every connection attempt, so a changed file needs no reload. The
daemon reads it once at start; `setup` stops a running daemon.

## Daemon lifecycle

- `tab-triage daemon run` runs it in the foreground. Any CLI command that needs
  the daemon and finds no live socket starts `daemon run` detached (own
  session, output appended to the daemon log) and waits for the socket.
- At start the daemon binds the TCP port first, then the socket. A second
  daemon fails on the port and exits; the port is the lock.
- It exits after 30 minutes with no CLI request in flight or received and no
  request from an extension (`TAB_TRIAGE_IDLE_SECS` overrides, for tests);
  pings and other events do not count. It also exits on `daemon.stop`,
  SIGTERM, SIGINT or SIGHUP. On exit it removes the socket.
- A sleeping service worker only retries on its 30-second alarm, so after a
  daemon start an instance can take that long to appear. While the daemon has
  been up for less than 35 seconds (`daemon.status` reports `uptimeMs`), the
  CLI therefore waits for the instance it wants. With `--instance`, that is an
  instance the value could select. Without it, the choice is implicit, so the
  CLI waits for at least one instance and for every instance it took a
  snapshot of in the last week; otherwise a command would silently go to
  whichever profile connected first.

## Framing

**WebSocket (daemon ⇄ extension).** Each message is one JSON text frame. No
size limit is imposed by the protocol; the daemon accepts messages up to
64 MiB. The daemon rejects the upgrade (HTTP 403) unless the `Origin` header is
the allowed origin and the path is `/link`.

**Socket (CLI ⇄ daemon).** One request per connection. The CLI writes one line
of JSON, the daemon writes one line of JSON back and closes. No timeout on the
daemon side: `wait` requests are held open for minutes.

## Handshake

Both sides prove they hold the pairing secret before anything else is said, so
the secret never crosses the connection and the extension knows it is not
handing tab data to some other program on that port.

`key` is the 32 secret bytes (the hex decoded). Nonces are 32 hex chars (16
random bytes). `HMAC` is HMAC-SHA-256, written as lowercase hex. The message is
the UTF-8 of the label, then the two nonces as written, joined by `:`.

1. extension → daemon: `{"event": "auth.hello", "nonce": "<clientNonce>"}`
2. daemon → extension: `{"event": "auth.challenge", "nonce": "<serverNonce>", "proof": HMAC(key, "tab-triage/daemon/v1:<clientNonce>:<serverNonce>")}`
3. The extension checks the proof and closes the socket if it is wrong
   (connection state `auth_failed`). Otherwise extension → daemon:
   `{"event": "auth.proof", "proof": HMAC(key, "tab-triage/extension/v1:<clientNonce>:<serverNonce>")}`
4. The daemon checks the proof in constant time and closes the socket if it is
   wrong. Any other message before step 4 succeeds closes the socket. A
   handshake not finished within 10 seconds is closed.

Then the extension sends `hello` and the daemon answers `welcome`.

Test vector, asserted by both sides' unit tests:

| | |
| --- | --- |
| secret | `000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f` |
| clientNonce | `00112233445566778899aabbccddeeff` |
| serverNonce | `ffeeddccbbaa99887766554433221100` |
| daemon proof | `06c9fbadb1b44f89b60190981c340cb65724a8662114f8f778288b9114129783` |
| extension proof | `09a38fc6cee5d56c6fe1037bddfd45a92b04cc306553671fbf6ac21ebf7b6700` |

## Messages

Request (CLI → daemon): `{"id": <number>, "method": "<name>", "instance": "<instanceId>", "params": {…}}`

Relayed request (daemon → extension): `{"id": <number>, "method": "<name>", "params": {…}}`

Response: `{"id": <id>, "result": <any>}` or
`{"id": <id>, "error": {"code": "<code>", "message": "<text>"}}`

The daemon rewrites ids on each WebSocket so that concurrent clients don't
collide, and restores the client's id in the reply. `instance` is required for
every relayed method and absent for the `daemon.*` methods.

The extension may also send requests to the daemon, with a **string** id
(`"x1"`, `"x2"`, …) so they cannot be mistaken for the daemon's numeric ids.
Either side tells a request (has `method`) from a response (has `result` or
`error`) from an event (has `event`).

Events have no `id`:

- extension → daemon, first message after the handshake:
  `{"event": "hello", "instanceId": "<uuid>", "name": "<name or null>", "extensionVersion": "0.2.0", "browser": "<Google Chrome | Brave | Microsoft Edge | Chromium | … or null>"}`
  - `browser` is what the extension can tell about itself (`navigator.brave`,
    `navigator.userAgentData.brands`). It is a label for listings only.
  - A second connection with the same `instanceId` replaces the first, which
    the daemon closes.
- daemon → extension, in reply:
  `{"event": "welcome", "daemonVersion": "0.2.0", "reload": false, "diskVersion": "0.2.0"}`
  - `diskVersion` is the version in the unpacked extension's manifest on disk
    (null if unreadable). `reload: true` means it differs from the running
    extension's version; the extension then calls `chrome.runtime.reload()`,
    once per `diskVersion` (it remembers the last one it reloaded for), so an
    extension loaded from some other directory cannot loop.
- extension → daemon, whenever the instance name changes:
  `{"event": "renamed", "name": "<name>"}`
- daemon → extension every 20 seconds: `{"event": "ping"}`; the extension
  answers `{"event": "pong"}`. The traffic keeps the service worker awake for
  as long as the daemon runs, so a held `wait` is not cut off. The daemon drops
  a connection that has not answered for 60 seconds.

### Naming an instance

An instance has no name until the user gives it one: on the review page (a
"Name this profile" field, shown while unnamed; the page opens by itself when
the extension is first installed) or with `tab-triage rename <name>`. The
extension slugs the name: lowercase, then NFKD with the combining accents
dropped (`é` → `e`), then `[a-z0-9-]`, other runs → `-`. The daemon slugs names
the same way (`src/slug.rs`) for the checks below; the two share their test
cases.

Two instances must not share a name, because the name addresses the instance
and names its context directory:

- `instance.rename` from the CLI: the daemon answers `invalid_params` itself,
  without relaying, when another connected instance has that name (after
  slugging).
- From the review page: when connected, the extension first asks the daemon
  `name.check` and refuses the name if it is taken. When not connected it
  accepts the name.
- Names given while apart can still collide. `tab-triage instances` says so,
  and the CLI then only accepts an instance id prefix for those instances.

An unnamed instance works (it is addressed by id prefix, or implicitly when it
is the only one) but has no per-instance context files.

### Extension → daemon methods

- `name.check` `{name}` → `{"name": "<slug>", "available": boolean}`. `available` is false when
  another connected instance has that name.
- `prefs.get` `{}` → `{"path": "~/.config/tab-triage/<name>/AGENTS.md", "content": "<file text>" | null}`.
  The instance's own preferences file, the one the CLI's snapshot prints as
  "Instance preferences". `content` is `null` when the file does not exist;
  `path` is for display.
- `prefs.set` `{content: string}` → `{"path": "~/.config/tab-triage/<name>/AGENTS.md"}`.
  Writes that file (creating its directory) through a temporary file and a
  rename, so a reader never sees half of it. Content over 65536 bytes (UTF-8)
  → `invalid_params`.

The file is always the connection's own instance's, named after the instance
as the daemon knows it (`hello`, `renamed`); no path comes from the caller. An
instance with no name has no file: both methods answer `invalid_params` and
ask the user to name the profile first. Read and write failures are
`internal`. Requests from the extension count as activity for the idle exit.

### Error codes

`unknown_method`, `invalid_params`, `not_found` (tab, batch, session, group),
`not_loaded` (content of an unloaded tab without `load`), `stale` (a submitted
batch names a tab that is not what the caller last saw), `not_pending`
(resolving a batch that isn't pending), `unsupported` (browser lacks the API,
e.g. tab groups), `extension_disconnected` (daemon-generated: the named
instance is not connected, or it went away before answering), `internal`.

## Methods

The `daemon.*` methods are answered by the daemon. Everything else is relayed
to the instance named in the request.

The review page calls the relayed methods through `chrome.runtime.sendMessage`;
its calls are attributed to the user, and it alone may call `session.done`.

### `daemon.status` → Status

```json
{"version": "0.2.0", "pid": 1234, "port": 47821, "uptimeMs": 5210, "idleExitMs": 1800000,
 "instances": [Instance]}
```

**Instance**

```json
{"instanceId": "…", "name": "work" | null, "browser": "Google Chrome" | null,
 "extensionVersion": "0.2.0", "connectedAt": 1797430000000}
```

Only instances that have finished the handshake and said `hello` are listed.

### `daemon.stop` → `{}`

The daemon answers, then exits.

### `instance.rename` `{name}` → `{name}`

See "Naming an instance".

### `snapshot` `{}` → Snapshot

```json
{
  "capturedAt": 1797430000000,
  "browserRun": "<random id, new each time the browser starts or the extension is reloaded>",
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

`duplicates` lists sets of duplicate tab ids. Two tabs are duplicates when
their full URLs are equal, or when their page URLs (below) are equal **and**
their titles are equal and non-empty. Each set is a connected component of
that relation. `session` is the current session, if any. The extension's own
pages (the review page) are left out.

**Page URL.** A URL's `#fragment` is dropped only when it is a plain anchor:
it contains none of `/`, `=`, `&`. Otherwise the whole URL is kept, because
hash-routed apps keep the page's identity in the fragment
(`https://spinnaker.example.com/#/applications/alpha/executions`,
`https://search.example.com/#q=logs&t=All`). So `https://example.com/a#intro`
has the page URL `https://example.com/a`, while those two keep theirs whole.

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
  "firstVisit": 1795000000000, "visitCount": 5,
  "bookmarkedIn": ["Other Bookmarks/JIRA"]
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
- `bookmarkedIn` lists the paths of the bookmark folders that already hold the
  tab's URL, in tree order; empty when it is not bookmarked. URLs are compared
  as page URLs (see above), with no title check.
- `status` is `"unloaded"`, `"loading"`, `"complete"` or `null`. The CLI's
  text snapshot flags a tab `unloaded` when `discarded` is true or `status` is
  `"unloaded"`: exactly the tabs `content` refuses without `load`.

### `bookmarks` `{foldersOnly?: boolean}` → BookmarkNode[]

The tree from `chrome.bookmarks.getTree()`, roots unwrapped.
`{"id": "5", "title": "JIRA", "path": "Other Bookmarks/JIRA", "urlCount": 5, "children": [...]}`;
URL nodes (`{"id","title","url"}`) are included unless `foldersOnly`.

### `content` `{tabId, maxChars?: number = 4000, load?: boolean = false}` → Content

```json
{"tabId": 101, "url": "…", "title": "…", "text": "…", "totalChars": 18234, "truncated": true, "loaded": false}
```

Text is `document.body.innerText` with runs of blank lines collapsed. For a
discarded or never-loaded tab: with `load: false` → error `not_loaded`
(message `tab <id> is not loaded`; the CLI adds a line saying that `--load`
loads the page in the user's browser first); with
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
  A batch whose undo fails is skipped and stays undoable; the others are still
  undone and stored. If any failed, the call then fails with `internal`, whose
  message says how many were undone and names each failed batch with its
  reason: `undid 2 batches; 1 batch could not be undone: b7 (…)`.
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

**Store before act.** A batch is written to storage, as `applied` or
`accepted` with no item outcomes yet, before its run starts. A `close`, or a
`bookmark` with `close`, is written again just before its tabs are closed,
with each tab's URL and placement stored and its outcome still `null`. So
when the browser exits mid-run (closing the last window can do that) or the
service worker dies, the batch has a record and can be undone. In a
`batch.submit` with several batches, each is stored before it runs; if one
throws, the batches before it stay stored, it is stored settled (below, with
the error as the reason), the ones after it are not created, and the call
fails with that error. A `batch.resolve` whose run throws likewise leaves the
batch `accepted` and settled.

**Settling a run cut short.** A finished run gives every item an outcome.
When the service worker starts, each `applied` or `accepted` batch of the
current session that still has an item with outcome `null` is settled from
the tabs open now:

- an item the run was about to close (`close`, or `bookmark` with `close`):
  a tab that is gone, or whose id now holds another URL, was closed (`done`,
  so undo reopens it). A tab still open at its URL was not: for `close` it
  gets `error`; for `bookmark` it stays `done` (it was bookmarked) with an
  `error` saying it was not closed, and undo removes the bookmark without
  reopening the tab;
- any other selected item gets `error`, with the message `interrupted: the
  browser or the extension stopped before this tab was handled`;
- an unselected item gets `skipped_unselected`.

`undoable` is then recomputed: true when some item is `done`.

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
  from its current URL (compared as page URLs, with no title check), the whole
  call fails with `stale` before anything is executed, and the message lists
  the tabs. The CLI fills `expect` from the last snapshot it printed for that
  instance, so an agent acting on an old snapshot cannot close a tab the user
  has since reused.
- `batch.list` `{sessionId?: string, status?: string}` → Batch[].
- `batch.resolve` `{batchId, decision: "accept" | "reject", excludeTabIds?: number[], note?: string, action?: Action}` → Batch.
  The same code path as the review page buttons, with `resolvedBy: "agent"`.
  `action`, when present, replaces the batch's action before executing.
  `not_pending` if the batch isn't pending. A group-level batch
  (`update_group`, `move_group`) acts on the whole group, so a non-empty
  `excludeTabIds` for one → `invalid_params`; the review page shows its tabs
  without ticks.
- `batch.withdraw` `{batchId}` → Batch. Agent retracts a pending proposal.
- `batch.undo` `{batchId}` → Batch. Reverses an `applied` or `accepted` batch;
  `invalid_params` if it is not undoable.

### `wait` `{timeoutMs?: number = 600000}` → `{"reason": "done" | "all_resolved" | "timeout", "session": Session}`

Resolves when the user presses Done on the review page, when no batch of the
current session is `pending` any more, or at the timeout. If nothing is pending
when called, resolves at once with `all_resolved` (or `done` if the user had
already pressed Done). `not_found` when there is no session. A `timeoutMs`
above 2147483647 (about 24.8 days, the longest timer the browser keeps) is
treated as that.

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
| `bookmark` | remove the created bookmarks; remove folders the action created if they are empty; reopen the tabs it closed if `close` was set (a tab that was bookmarked but could not be closed keeps outcome `done`, with an `error` saying so, and is not reopened) |
| `group` | return each tab to its previous group, or ungroup it, and to its previous index |
| `ungroup` | put each tab back in its previous group (recreated if gone) |
| `update_group` | restore the previous title, color, collapsed |
| `move`, `move_group` | move back to the previous window and index (and group) |

Undo of `close` and `bookmark` survives a browser restart; the others depend on
tab and group ids and are best-effort (`undoable` becomes `false` after a
restart for those).

An undo that fails leaves the batch as it was (`applied` or `accepted`,
undoable). For `group`, `ungroup` and `move` that includes a partial failure:
if any tab could not be put back the undo fails (message `2 of 9 tabs could
not be put back: …`), and a retry moves every tab again, keeping a group the
first attempt recreated.
