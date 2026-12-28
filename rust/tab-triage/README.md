# tab-triage

Lets a coding agent (Claude Code, Codex, pi) triage a pile of open browser tabs:
close, bookmark and group them. The agent applies what is obvious and proposes
the rest; you accept or reject proposals on a review page in the browser.

Works with Chromium-based browsers. Tab groups need a browser that implements
them (Chrome, Edge, Brave); Arc and Opera reportedly do not.

## Parts

```
agent ─▶ tab-triage CLI ─▶ daemon ◀─ extension (service worker + review page)
          unix socket       WebSocket on 127.0.0.1
```

- **`tab-triage`** (Rust): the CLI the agent runs, and a small daemon the CLI
  starts on first use and that exits after 30 idle minutes. One binary with
  the extension and the skill embedded.
- **Extension** (`extension/`, TypeScript): reads tabs, groups and bookmarks,
  executes actions, keeps the proposal queue and undo journal, and serves the
  review page. It holds all state, so reviewing works with no agent and no
  daemon running. It connects out to the daemon; the browser never starts a
  program.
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
- a pairing file, `pairing.json`, inside that folder: the daemon's port and a
  random secret that the daemon and the extension prove to each other before
  they exchange anything (`setup --port <n>` changes the port, default 47821);
- the skill into `~/.claude/skills/tab-triage` and `~/.agents/skills/tab-triage`.

Then, once per browser profile:

1. Open `chrome://extensions` and turn on **Developer mode**.
2. Click **Load unpacked** and choose `~/.local/share/tab-triage/extension/`.
3. On the page that opens, give the profile a name (`work`, `personal`).

Leave Developer mode on: Chrome disables unpacked extensions when it is off.

The name is how you and the agent address that profile, and it names the
profile's preference folder. tab-triage reads no browser files, so it cannot
work the name out itself. `tab-triage rename` changes it, and
`tab-triage instances` lists the connected profiles.

The first command after a while starts the daemon and can then wait up to 30
seconds: a sleeping extension only looks for the daemon that often.

To upgrade, run both install commands again; the extension reloads itself.
`tab-triage uninstall` stops the daemon and removes the extension folder, the
installed skill and the tool's state folder (`~/.local/state/tab-triage`: the
record of what the last snapshots showed, and the daemon log). Your preference
files in `~/.config/tab-triage` stay. Remove the extension itself on your
browser's extensions page; that also deletes the sessions it stored.

## Use

Ask your agent to triage your tabs; the skill takes it from there. A run:

1. The agent takes a snapshot and opens a session.
2. It applies the obvious changes and proposes the rest, in batches that each
   carry a reason.
3. You review on the extension's page (toolbar button, or `tab-triage review`):
   untick tabs, switch a batch between close, bookmark and group, edit a
   group name or bookmark folder, leave a note, then accept or reject. Accepting executes
   in the browser at once. Everything the agent applied on its own is listed
   there too, with undo.
4. Or tell the agent which proposals to accept; it resolves them for you, and
   the page records that the agent did it.

Pending proposals expire when a new session starts, when the browser
restarts, and after 24 hours, so a stale proposal never acts on a browser that
has moved on. For the same reason `apply` and `propose` refuse to act on a tab
that has navigated since the agent's last snapshot, or after a browser restart.
`tab-triage sessions` lists past runs and `tab-triage session show <id>` shows
one; `session show --rows` adds a line for every tab.

## Preferences and memory

Plain files, printed at the top of every snapshot:

| File | Written by | For |
| --- | --- | --- |
| `~/.config/tab-triage/AGENTS.md` | you | preferences for every instance |
| `~/.config/tab-triage/<instance>/AGENTS.md` | you | preferences for one browser profile |
| `~/.config/tab-triage/<instance>/MEMORY.md` | the agent | short notes on preferences it learned |

The review page's Preferences panel edits the profile's `AGENTS.md`. The
daemon writes the file, so the panel saves while the daemon is running: during
an agent's run, or after any `tab-triage` command. The agent writes to that
file only a line you approved.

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
installed copy; it has the same ID. Copy `pairing.json` into it from the
installed copy after each build, or it will not connect.

`tab-triage daemon run` runs the daemon in the foreground; `daemon status` and
`daemon stop` do what they say. Its log is `~/.local/state/tab-triage/daemon.log`.

## Limits

- Undo recreates a closed tab from its URL at its old place and group. Scroll
  position, typed text and back-history are not restored.
- Reading a tab's text (`tab-triage content`) needs the page to be loaded;
  `--load` loads it.
- Any process running as you can drive the extension: it can connect to the
  CLI's socket and read the pairing secret. Other users on the machine and web
  pages cannot: the daemon listens on `127.0.0.1` only, accepts only the
  extension's origin, and both ends must prove they hold the secret.
- While no daemon is running, each profile's extension tries the port every 30
  seconds.
