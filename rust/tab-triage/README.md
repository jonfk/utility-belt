# tab-triage

Lets a coding agent (Claude Code, Codex, pi) triage a pile of open browser tabs:
close, bookmark and group them. The agent applies what is obvious and proposes
the rest; you accept or reject proposals on a review page in the browser.

Works with Chromium-based browsers. Tab groups need a browser that implements
them (Chrome, Edge, Brave); Arc and Opera reportedly do not.

## Parts

```
agent ─▶ tab-triage CLI ─▶ native host ─▶ extension (service worker + review page)
          unix socket       native messaging
```

- **`tab-triage`** (Rust): the CLI the agent runs, and, when the browser
  starts it, the native-messaging host. One binary with the extension and
  the skill embedded.
- **Extension** (`extension/`, TypeScript): reads tabs, groups and bookmarks,
  executes actions, keeps the proposal queue and undo journal, and serves the
  review page. It holds all state, so reviewing works with no agent running.
- **Skill** (`skill/tab-triage/SKILL.md`): tells the agent how to run a triage
  and what to apply versus propose.

The tool enforces no policy: the agent can apply or propose any action. The
skill and your preference files steer it, and every action can be undone.

[`docs/protocol.md`](docs/protocol.md) is the contract between the parts.

## Install

Needs `cargo`, `pnpm` and `just`. pnpm fetches the Node version the extension's
tooling needs, so the Node on your `PATH` does not matter.

```sh
just install-tab-triage
tab-triage setup
```

`setup` writes, and lists as it goes:

- the unpacked extension to `~/.local/share/tab-triage/extension/`;
- a native-messaging host manifest (`ca.jonfk.tab_triage.json`) into the
  `NativeMessagingHosts` folder of each installed browser, which is what
  allows the extension to start `tab-triage`;
- the skill into `~/.claude/skills/tab-triage` and `~/.agents/skills/tab-triage`.

Then, once per browser profile:

1. Open `chrome://extensions` and turn on **Developer mode**.
2. Click **Load unpacked** and choose `~/.local/share/tab-triage/extension/`.

Leave Developer mode on: Chrome disables unpacked extensions when it is off.

The extension names the instance after the browser profile when it can tell
which one it is in (this can take up to a minute after the first load);
otherwise its page asks. `tab-triage instances` lists the connected ones.

To upgrade, run both install commands again; the extension reloads itself.
`tab-triage uninstall` removes everything `setup` wrote except your
preference files.

## Use

Ask your agent to triage your tabs; the skill takes it from there. A run:

1. The agent takes a snapshot and opens a session.
2. It applies the obvious changes and proposes the rest, in batches that each
   carry a reason.
3. You review on the extension's page (toolbar button, or `tab-triage review`):
   untick tabs, switch a close to bookmark-and-close, edit a group name or
   bookmark folder, leave a note, then accept or reject. Accepting executes
   in the browser at once. Everything the agent applied on its own is listed
   there too, with undo.
4. Or tell the agent which proposals to accept; it resolves them for you, and
   the page records that the agent did it.

Pending proposals expire when a new session starts, when the browser
restarts, and after 24 hours, so a stale proposal never acts on a browser that
has moved on. For the same reason `apply` and `propose` refuse to act on a tab
that has navigated since the agent's last snapshot, or after a browser restart. `tab-triage sessions` and `tab-triage session show
<id>` show past runs.

## Preferences and memory

Plain files, printed at the top of every snapshot:

| File | Written by | For |
| --- | --- | --- |
| `~/.config/tab-triage/AGENTS.md` | you | preferences for every instance |
| `~/.config/tab-triage/<instance>/AGENTS.md` | you | preferences for one browser profile |
| `~/.config/tab-triage/<instance>/MEMORY.md` | the agent | short notes on preferences it learned |

## Development

```sh
cd extension && pnpm install && pnpm run check && pnpm run test && pnpm run build
cargo test
```

The extension's tooling is [Vite+](https://viteplus.dev): `vp pack` bundles the
two scripts and copies `static/`, `vp test` runs the tests, and `vp check`
formats, lints and type-checks (`pnpm run fix` applies the fixes).

The crate embeds `extension/dist`, so build the extension before `cargo build`.
To iterate on the extension, load `extension/dist` unpacked instead of the
installed copy; it has the same ID.

## Limits

- Undo recreates a closed tab from its URL at its old place and group. Scroll
  position, typed text and back-history are not restored.
- Reading a tab's text (`tab-triage content`) needs the page to be loaded;
  `--load` loads it.
- Any process running as you can connect to the socket and drive the
  extension. The socket is not reachable by other users or over the network.
