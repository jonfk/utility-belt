---
name: tab-triage
description: Triage the user's open browser tabs with the `tab-triage` CLI, closing, bookmarking and grouping them, applying the obvious changes and proposing the rest for review. Use when the user asks to clean up, organize, triage or review their tabs or tab groups.
---

Triage the user's tab pile through `tab-triage`, a CLI that talks to an extension in their browser. `tab-triage --help` and `tab-triage <command> --help` document every command and flag; this document covers what help cannot tell you.

## Vocabulary

- **Instance**: one browser profile running the extension. `tab-triage instances` lists them; `-i <name>` selects one. Triage one instance per run. When several are connected and the user named none, ask which.
- **Batch**: one action over a set of tabs, with a rationale. `apply` executes a batch now. `propose` queues it on the user's review page. Either way it is journaled and `undo` reverses it.
- **Session**: one triage run. `session start` opens one and expires every proposal still pending from earlier sessions. Pending proposals also expire after 24 hours and when the browser restarts; an expired proposal means the work is redone from a fresh snapshot.
- **Tab ids** hold only for the current browser run. Take them from the latest snapshot. `apply` and `propose` fail with `stale` when a tab has navigated or the browser has restarted since your last snapshot; take a new one and decide again.

## Steps

1. **Snapshot.** Run `tab-triage snapshot`. Its first sections are the user's preferences and your memory for this instance; they override the defaults in this document.
2. **Open a session.** `tab-triage session start --title "<what this run is about>"`.
3. **Sort every tab** into one of three piles: apply now, propose, or leave. Use the steering below, and gather evidence wherever a title and URL do not settle it. Done when every tab in the snapshot sits in exactly one pile.
4. **Apply** the first pile, batch by batch.
5. **Propose** the second pile, batch by batch.
6. **Hand over.** Tell the user what you applied (counts per kind of action) and how many proposals wait, run `tab-triage review` to open the review page, then `tab-triage wait`. The user either decides on the page, or tells you in conversation what to accept and reject, which you carry out with `tab-triage resolve`. `wait` ending with `reason: timeout` means the user has not finished: the proposals are still undecided. Where your harness can run a command in the background and wake you when it exits, run `wait` that way with a long `--timeout`; otherwise end your turn and read the outcome when the user says they are done.
7. **Close the loop** once nothing is pending. The output of `wait` is the outcome: every batch with its status, the user's note, and the tabs they left out. Treat each note as an instruction: re-propose differently, apply what they asked, or drop it. A note that asks for work beyond tab operations (a summary, research) gets a one-line scope check with the user before the work starts. Update memory if a decision revealed a standing preference. Report what was closed, bookmarked and grouped, and what remains open and why.

## Steering

These defaults decide which pile a tab lands in. The user's preference files and your memory take precedence.

**Apply now**
- Duplicates, as the snapshot lists them under `Duplicates` (the same URL, or the same page and title at different anchors): close all but one, keeping the copy that is in a group, otherwise the most recently active.
- Blank and new-tab pages.
- An ungrouped tab that plainly belongs to an existing group (same repository, ticket, document set): add it to that group.

**Propose**
- Every other close.
- Creating a group, bookmarking, moving tabs between existing groups, renaming or dissolving a group.

**Leave**
- Pinned tabs, the active tab of each window, tabs playing audio.

### Reading this user's tabs

The user keeps tabs open for work still in progress, often without grouping them. Age alone is weak evidence. A tab is stale when something shows the work is over or the page was a one-off:

- the pull request is merged, the ticket closed, the document shipped;
- a newer tab covers the same thing;
- it was a means to an end: a search results page, a login or SSO redirect, an error page, a finished checkout or form confirmation.

Several related tabs with no group are work in progress that deserves a group. Extend the user's existing groups before creating parallel ones.

A page the user returns to (high `visits`, a dashboard, runbook or reference) is a bookmark candidate: bookmark it, and close it too unless it is in active use. `tab-triage bookmarks` shows the existing folders; reuse one that fits before naming a new one.

A tab whose line says `bookmarked in "<folder>"` is already saved there. It needs no second bookmark, and closing it loses little: propose the close and name the folder in the batch's reason.

Where the user's preferences name a page archive or history search, a closed tab's content stays findable, which lowers the cost of a close.

## Evidence

- **Snapshot fields.** `opened` and `active` ages, `from` (the page the tab was opened from), `visits`, `bookmarked in` (the bookmark folders that already hold the tab's URL), and flags. A `~` marks an age estimated from browser history.
- **Page text.** `tab-triage content <tab>` returns the tab's readable text. For a tab flagged `unloaded` it fails unless you pass `--load`, which loads the page in the user's browser: it sends requests with the user's cookies, uses memory, leaves the tab loaded, and on some sites marks items as read. Weigh that per tab.
- **Outside the browser.** Any other tool you have is fair game for reading state: `gh` for a pull request, an issue tracker, a web fetch of a public URL. Changes outside the browser are a separate matter that needs the user's word.

## Batches

A batch is what the user accepts or rejects at a glance, so give each one a single reason.

- State the evidence in the rationale: "PR #412 merged Dec 2; 6 tabs from its review" tells the user why, where "close 6 GitHub tabs" repeats the action.
- Split a batch whose tabs differ in how sure you are.
- Many batches go in one call: `--file` takes a JSON array, and `tab-triage propose --help` shows its shape.
- On the review page the user can untick tabs, switch a batch between close, bookmark and group, edit the group name or bookmark folder, and leave a note.
- `undo` restores a closed tab at its old place and group from its URL. Scroll position, typed text and back-history are gone, so a tab that may hold unsaved input (an editor, a half-filled form, a draft) belongs in a proposal that says so.

## Resolving for the user

`tab-triage resolve <batch> --accept|--reject` does exactly what the review page buttons do and records that the agent did it. Use it when the user tells you which proposals to accept or reject. `--exclude` leaves tabs out; `--note` records why.

`tab-triage withdraw <batch>` retracts a proposal you want to replace.

## Memory

The snapshot prints the path of `MEMORY.md` for this instance. It is yours to edit, and it is read at the start of every future run, so keep it short. Only what the user decided counts as evidence: a batch they accepted, rejected or edited, or a note they wrote. A proposal that is `expired`, `withdrawn` or still `pending` records no opinion. A line earns its place when a decision or note shows a preference certain to apply again, for example "Grafana dashboards: keep open". One line per preference. Merge and rewrite instead of appending, and delete a line the user has since contradicted. What happened in this session stays in the session.

The `AGENTS.md` files shown in the snapshot belong to the user. When a decision of theirs reads as a standing rule, show them the exact line and write it to the instance's file once they say yes. They can also edit that file themselves under Preferences on the review page.

## When a command fails

- **No instance connected**: the browser is closed or the extension is not loaded. `tab-triage setup` prints the install steps.
- **`unsupported` on a group action**: this browser has no tab groups. Bookmark folders are the fallback for keeping related tabs together.
- **`not_found` on a tab**: the tab closed or the browser restarted. Take a new snapshot.
- **Version mismatch warning**: the user reruns `tab-triage setup`.
