//! Compact, stable text output for an LLM reader.

use std::collections::HashMap;
use std::fmt::Write as _;

use serde_json::Value;

use crate::model::{Batch, BookmarkNode, Content, Item, Session, SessionSummary, Snapshot, Tab};

pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `5m`, `3h`, `12d`, `8w`, `14mo`.
pub fn relative(then_ms: f64, now_ms: f64) -> String {
    let mins = ((now_ms - then_ms) / 60_000.0).max(0.0).floor() as u64;
    let hours = mins / 60;
    let days = hours / 24;
    if mins < 60 {
        format!("{mins}m")
    } else if hours < 48 {
        format!("{hours}h")
    } else if days < 56 {
        format!("{days}d")
    } else if days < 182 {
        format!("{}w", days / 7)
    } else {
        format!("{}mo", days * 12 / 365)
    }
}

pub fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// Single line, at most `max` characters (ending in `…` when cut).
pub fn truncate(s: &str, max: usize) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let clean = clean.trim();
    if clean.chars().count() <= max {
        return clean.to_string();
    }
    let mut out: String = clean.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// `YYYY-MM-DD HH:MM` in local time.
pub fn local_datetime(ms: f64) -> String {
    let t = (ms / 1000.0).floor() as libc::time_t;
    // SAFETY: localtime_r only writes into the tm we own.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() {
        return "unknown time".into();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

const COUNT_ORDER: &[&str] = &[
    "pending",
    "applied",
    "accepted",
    "rejected",
    "expired",
    "withdrawn",
    "undone",
];

/// `s3 "title", started 2h ago: 2 pending, 4 applied`
pub fn session_line(s: &SessionSummary, now: f64, mark_current: bool) -> String {
    let mut out = s.id.clone();
    if let Some(t) = s.title.as_deref().filter(|t| !t.is_empty()) {
        let _ = write!(out, " \"{}\"", truncate(t, 80));
    }
    if mark_current && s.current {
        out.push_str(" (current)");
    }
    if let Some(c) = s.created_at {
        let _ = write!(out, ", started {} ago", relative(c, now));
    }
    if let Some(e) = s.ended_at {
        let _ = write!(out, ", ended {} ago", relative(e, now));
    }
    let mut counts: Vec<String> = COUNT_ORDER
        .iter()
        .filter_map(|k| {
            s.counts
                .get(*k)
                .filter(|n| **n > 0)
                .map(|n| format!("{n} {k}"))
        })
        .collect();
    counts.extend(
        s.counts
            .iter()
            .filter(|(k, n)| **n > 0 && !COUNT_ORDER.contains(&k.as_str()))
            .map(|(k, n)| format!("{n} {k}")),
    );
    if counts.is_empty() {
        out.push_str(": no batches");
    } else {
        let _ = write!(out, ": {}", counts.join(", "));
    }
    out
}

/// One-phrase description of an Action.
pub fn action_summary(a: &Value) -> String {
    let ty = a.get("type").and_then(Value::as_str).unwrap_or("?");
    let s = |k: &str| a.get(k).and_then(Value::as_str);
    let n = |k: &str| a.get(k).and_then(Value::as_i64);
    let window = n("windowId")
        .map(|w| format!(" in window {w}"))
        .unwrap_or_default();
    match ty {
        "bookmark" => {
            let mut out = format!("bookmark to \"{}\"", s("folder").unwrap_or(""));
            if a.get("close").and_then(Value::as_bool) == Some(true) {
                out.push_str(" and close");
            }
            out
        }
        "group" => match n("groupId") {
            Some(g) => format!("group into {g}"),
            None => {
                let mut out = format!("group as \"{}\"", s("title").unwrap_or(""));
                if let Some(c) = s("color") {
                    let _ = write!(out, " {c}");
                }
                out + &window
            }
        },
        "update_group" => {
            let mut out = format!("update_group {}", n("groupId").unwrap_or(-1));
            if let Some(t) = s("title") {
                let _ = write!(out, " title=\"{t}\"");
            }
            if let Some(c) = s("color") {
                let _ = write!(out, " color={c}");
            }
            if let Some(c) = a.get("collapsed").and_then(Value::as_bool) {
                let _ = write!(out, " collapsed={c}");
            }
            out
        }
        "move" => format!("move to index {}{window}", n("index").unwrap_or(-1)),
        "move_group" => format!(
            "move_group {} to index {}{window}",
            n("groupId").unwrap_or(-1),
            n("index").unwrap_or(-1)
        ),
        other => other.to_string(),
    }
}

const OUTCOME_ORDER: &[&str] = &[
    "done",
    "skipped_gone",
    "skipped_changed",
    "skipped_unselected",
    "error",
];

/// `8 done, 1 skipped_gone`, once any item ran; None before.
fn outcome_counts(b: &Batch) -> Option<String> {
    if !b.items.iter().any(|i| i.outcome.is_some()) {
        return None;
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for i in &b.items {
        *counts
            .entry(i.outcome.as_deref().unwrap_or("not_run"))
            .or_default() += 1;
    }
    let mut parts: Vec<String> = OUTCOME_ORDER
        .iter()
        .filter_map(|k| counts.remove(k).map(|n| format!("{n} {k}")))
        .collect();
    let mut rest: Vec<_> = counts.into_iter().collect();
    rest.sort();
    parts.extend(rest.into_iter().map(|(k, n)| format!("{n} {k}")));
    Some(parts.join(", "))
}

/// `b7 pending close: 9 tabs` / `b7 applied close: 8 done, 1 skipped_gone`
pub fn submitted_batch(b: &Batch) -> String {
    let mut out = format!("{} {} {}", b.id, b.status, action_summary(&b.action));
    match outcome_counts(b) {
        Some(counts) => {
            let _ = write!(out, ": {counts}");
        }
        None if !b.items.is_empty() => {
            let _ = write!(out, ": {}", plural(b.items.len(), "tab"));
        }
        None => {}
    }
    for i in &b.items {
        if let Some(e) = &i.error {
            let _ = write!(out, "\n  {}: error: {}", i.tab_id, truncate(e, 200));
        }
    }
    out
}

fn status_label(b: &Batch) -> String {
    match (&b.resolved_by, b.status.as_str()) {
        (Some(by), s) if s != "pending" => format!("{s} by {by}"),
        (_, s) => s.to_string(),
    }
}

/// Batch header with its rationale, then what happened to it as a whole:
/// expiry, the user's edit, the user's note.
fn batch_head(b: &Batch) -> String {
    let mut out = format!(
        "{} [{}] {}: \"{}\"",
        b.id,
        status_label(b),
        action_summary(&b.action),
        truncate(&b.rationale, 300)
    );
    if let Some(r) = &b.expired_reason {
        let _ = write!(out, "\n  expired: {r}");
    }
    if let Some(orig) = b.original_action.as_ref().filter(|v| !v.is_null()) {
        let _ = write!(
            out,
            "\n  edited by user; originally: {}",
            action_summary(orig)
        );
    }
    if let Some(n) = b.note.as_deref().filter(|n| !n.trim().is_empty()) {
        let _ = write!(out, "\n  note: \"{}\"", note_text(n));
    }
    out
}

/// `\n  101 | title | url[ | outcome][ | error: …]`
fn push_item_row(out: &mut String, i: &Item, with_outcomes: bool) {
    let _ = write!(
        out,
        "\n  {} | {} | {}",
        i.tab_id,
        truncate(i.title.as_deref().unwrap_or(""), 80),
        truncate(i.url.as_deref().unwrap_or(""), 160)
    );
    if with_outcomes {
        match (&i.outcome, i.selected) {
            (Some(o), _) => {
                let _ = write!(out, " | {o}");
            }
            (None, false) => out.push_str(" | unselected"),
            (None, true) => {}
        }
        if let Some(e) = &i.error {
            let _ = write!(out, " | error: {}", truncate(e, 200));
        }
    }
}

/// Batch header, rationale and one line per item.
pub fn batch_block(b: &Batch, with_outcomes: bool) -> String {
    let mut out = batch_head(b);
    for i in &b.items {
        push_item_row(&mut out, i, with_outcomes);
    }
    out
}

/// Batch header, one line of counts, and rows only for the items that need
/// a look: unselected, or with an outcome other than `done`.
pub fn batch_summary(b: &Batch) -> String {
    let mut out = batch_head(b);
    if !b.items.is_empty() {
        let tabs = plural(b.items.len(), "tab");
        match outcome_counts(b) {
            Some(counts) => {
                let _ = write!(out, "\n  {tabs}: {counts}");
            }
            None => {
                let _ = write!(out, "\n  {tabs}");
                let unselected = b.items.iter().filter(|i| !i.selected).count();
                if unselected > 0 {
                    let _ = write!(out, ", {unselected} unselected");
                }
            }
        }
    }
    for i in b
        .items
        .iter()
        .filter(|i| !i.selected || i.outcome.as_deref().is_some_and(|o| o != "done"))
    {
        push_item_row(&mut out, i, true);
    }
    out
}

/// A user's note in full: notes are instructions, so nothing is cut. Lines
/// after the first are indented to line up under the first (`  note: "`).
fn note_text(note: &str) -> String {
    const INDENT: &str = "         ";
    note.trim()
        .lines()
        .map(|l| {
            l.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .enumerate()
        .map(|(i, l)| match (i, l.is_empty()) {
            (0, _) | (_, true) => l,
            _ => format!("{INDENT}{l}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Which item rows a session block prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rows {
    /// Every item of every batch.
    All,
    /// Per batch a counts line, plus the items `batch_summary` keeps.
    Notable,
}

pub fn session_block(s: &Session, now: f64, rows: Rows) -> String {
    let mut out = format!("session {}", session_line(&s.summary, now, true));
    if s.done {
        out.push_str("\nuser pressed Done");
    }
    for b in &s.batches {
        out.push('\n');
        out.push_str(&match rows {
            Rows::All => batch_block(b, true),
            Rows::Notable => batch_summary(b),
        });
    }
    out
}

pub fn bookmarks(nodes: &[BookmarkNode]) -> String {
    let mut out = String::new();
    fn walk(out: &mut String, nodes: &[BookmarkNode], depth: usize) {
        for n in nodes {
            let indent = "  ".repeat(depth);
            match &n.url {
                Some(url) => {
                    let _ = writeln!(
                        out,
                        "{indent}- {} | {}",
                        truncate(&n.title, 80),
                        truncate(url, 160)
                    );
                }
                None => {
                    let path = n.path.as_deref().unwrap_or(&n.title);
                    let _ = match n.url_count {
                        Some(c) => writeln!(out, "{indent}{path} ({c})"),
                        None => writeln!(out, "{indent}{path}"),
                    };
                    walk(out, &n.children, depth + 1);
                }
            }
        }
    }
    walk(&mut out, nodes, 0);
    out
}

pub fn content(c: &Content) -> String {
    let shown = c.text.chars().count();
    let total = c.total_chars.map(|t| t as usize).unwrap_or(shown);
    let mut status = format!("chars {shown}/{total}");
    if c.truncated {
        status.push_str(", truncated");
    }
    if c.loaded {
        status.push_str(", loaded for this read");
    }
    format!(
        "tab {} | {}\n{}\n{}\n{}",
        c.tab_id,
        truncate(c.title.as_deref().unwrap_or(""), 200),
        c.url.as_deref().unwrap_or(""),
        status,
        c.text.trim_end()
    )
}

/// One context file section for the snapshot.
pub struct ContextFile {
    pub heading: &'static str,
    pub display_path: String,
    pub content: Option<String>,
}

pub struct SnapshotHeader<'a> {
    pub instance: &'a str,
    pub browser: &'a str,
}

pub fn snapshot(
    snap: &Snapshot,
    header: &SnapshotHeader,
    context: &[ContextFile],
    now: f64,
) -> String {
    let captured = snap.captured_at.unwrap_or(now);
    let mut out = format!(
        "# tab-triage snapshot: instance {} ({}), {}\n",
        header.instance,
        header.browser,
        local_datetime(captured)
    );
    for c in context {
        let _ = writeln!(out, "## {}: {}", c.heading, c.display_path);
        match &c.content {
            Some(text) if !text.trim().is_empty() => {
                let _ = writeln!(out, "{}", text.trim_end());
            }
            Some(_) => out.push_str("(empty file)\n"),
            None => out.push_str("(no file)\n"),
        }
    }
    out.push_str("## Session\n");
    match &snap.session {
        Some(s) => {
            let _ = writeln!(out, "{}", session_line(s, captured, false));
        }
        None => out.push_str("none\n"),
    }
    out.push_str("## Summary\n");
    let _ = writeln!(
        out,
        "{}, {}, {}, {}, {} already bookmarked",
        plural(snap.windows.len(), "window"),
        plural(snap.tabs.len(), "tab"),
        plural(snap.groups.len(), "group"),
        plural(snap.duplicates.len(), "duplicate set"),
        plural(
            snap.tabs
                .iter()
                .filter(|t| !t.bookmarked_in.is_empty())
                .count(),
            "tab"
        )
    );

    let by_id: HashMap<i64, &Tab> = snap.tabs.iter().map(|t| (t.id, t)).collect();
    if !snap.duplicates.is_empty() {
        out.push_str("## Duplicates\n");
        for set in &snap.duplicates {
            let ids: Vec<String> = set.iter().map(i64::to_string).collect();
            let url = set
                .iter()
                .find_map(|id| by_id.get(id).and_then(|t| t.url.as_deref()))
                .unwrap_or("");
            let _ = writeln!(out, "[{}] {}", ids.join(" "), truncate(url, 160));
        }
    }

    out.push_str("## Tabs\n");
    let mut tabs: Vec<&Tab> = snap.tabs.iter().collect();
    let window_order: HashMap<i64, usize> = snap
        .windows
        .iter()
        .enumerate()
        .map(|(i, w)| (w.id, i))
        .collect();
    tabs.sort_by_key(|t| {
        (
            window_order
                .get(&t.window_id)
                .copied()
                .unwrap_or(usize::MAX),
            t.window_id,
            t.index,
        )
    });
    let groups: HashMap<i64, &crate::model::Group> =
        snap.groups.iter().map(|g| (g.id, g)).collect();
    let windows: HashMap<i64, &crate::model::Window> =
        snap.windows.iter().map(|w| (w.id, w)).collect();

    let mut current_window: Option<i64> = None;
    let mut current_group: Option<i64> = None;
    for t in tabs {
        if current_window != Some(t.window_id) {
            current_window = Some(t.window_id);
            current_group = None;
            let count = snap
                .tabs
                .iter()
                .filter(|x| x.window_id == t.window_id)
                .count();
            let mut parts: Vec<String> = Vec::new();
            if let Some(w) = windows.get(&t.window_id) {
                if w.focused {
                    parts.push("focused".into());
                }
                if let Some(s) = w.state.as_deref().filter(|s| *s != "normal") {
                    parts.push(s.into());
                }
                if let Some(k) = w.kind.as_deref().filter(|k| *k != "normal") {
                    parts.push(k.into());
                }
                if w.incognito {
                    parts.push("incognito".into());
                }
            }
            parts.push(plural(count, "tab"));
            let _ = writeln!(out, "window {} ({})", t.window_id, parts.join(", "));
        }
        if current_group != Some(t.group_id) {
            current_group = Some(t.group_id);
            if t.group_id == -1 {
                out.push_str("  ungrouped\n");
            } else {
                match groups.get(&t.group_id) {
                    Some(g) => {
                        let mut line = format!(
                            "  group {} \"{}\"",
                            g.id,
                            truncate(g.title.as_deref().unwrap_or(""), 80)
                        );
                        if let Some(c) = &g.color {
                            let _ = write!(line, " {c}");
                        }
                        if g.collapsed {
                            line.push_str(", collapsed");
                        }
                        let _ = writeln!(out, "{line}");
                    }
                    None => {
                        let _ = writeln!(out, "  group {}", t.group_id);
                    }
                }
            }
        }
        let _ = writeln!(out, "    {}", tab_line(t, captured));
    }
    out
}

fn tab_line(t: &Tab, now: f64) -> String {
    let mut fields = vec![
        t.id.to_string(),
        truncate(t.title.as_deref().unwrap_or(""), 80),
        truncate(t.url.as_deref().unwrap_or(""), 160),
    ];
    if let Some(c) = t.created_at {
        let approx = if t.created_at_source.as_deref() == Some("history") {
            "~"
        } else {
            ""
        };
        fields.push(format!("opened {approx}{} ago", relative(c, now)));
    }
    if let Some(a) = t.last_accessed {
        fields.push(format!("active {} ago", relative(a, now)));
    }
    if let Some(from) = t
        .opened_from_title
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(t.opened_from_url.as_deref())
    {
        fields.push(format!("from \"{}\"", truncate(from, 40)));
    }
    if let Some(v) = t.visit_count {
        fields.push(format!("visits {v}"));
    }
    if !t.bookmarked_in.is_empty() {
        let folders: Vec<String> = t
            .bookmarked_in
            .iter()
            .map(|f| format!("\"{}\"", truncate(f, 60)))
            .collect();
        fields.push(format!("bookmarked in {}", folders.join(", ")));
    }
    // `unloaded` is exactly when `content` refuses the tab without `--load`.
    let unloaded = t.discarded || t.status.as_deref() == Some("unloaded");
    let flags: Vec<&str> = [
        (t.pinned, "pinned"),
        (t.active, "active"),
        (t.audible, "audible"),
        (unloaded, "unloaded"),
        (t.incognito, "incognito"),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, f)| *f)
    .collect();
    if !flags.is_empty() {
        fields.push(flags.join(","));
    }
    fields.join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: f64 = 60_000.0;
    const HOUR: f64 = 60.0 * MIN;
    const DAY: f64 = 24.0 * HOUR;

    #[test]
    fn relative_times() {
        let now = 1_800_000_000_000.0;
        assert_eq!(relative(now, now), "0m");
        assert_eq!(relative(now + HOUR, now), "0m");
        assert_eq!(relative(now - 5.0 * MIN, now), "5m");
        assert_eq!(relative(now - 59.9 * MIN, now), "59m");
        assert_eq!(relative(now - 3.0 * HOUR, now), "3h");
        assert_eq!(relative(now - 47.0 * HOUR, now), "47h");
        assert_eq!(relative(now - 2.0 * DAY, now), "2d");
        assert_eq!(relative(now - 34.0 * DAY, now), "34d");
        assert_eq!(relative(now - 56.0 * DAY, now), "8w");
        assert_eq!(relative(now - 181.0 * DAY, now), "25w");
        assert_eq!(relative(now - 426.0 * DAY, now), "14mo");
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("exactly10!", 10), "exactly10!");
        assert_eq!(truncate("this is too long", 10), "this is t…");
        assert_eq!(truncate("ééééééé", 4), "ééé…");
        assert_eq!(truncate("a\nb\tc", 10), "a b c");
    }

    #[test]
    fn session_lines() {
        let s: SessionSummary = serde_json::from_value(serde_json::json!({
            "id": "s3", "title": "title", "createdAt": 0.0, "endedAt": null, "current": true,
            "counts": {"applied": 4, "pending": 2, "accepted": 1, "rejected": 1, "expired": 0}
        }))
        .unwrap();
        assert_eq!(
            session_line(&s, 2.0 * HOUR, false),
            "s3 \"title\", started 2h ago: 2 pending, 4 applied, 1 accepted, 1 rejected"
        );
        assert!(session_line(&s, 0.0, true).starts_with("s3 \"title\" (current),"));
    }

    #[test]
    fn submitted_batches() {
        let b: Batch = serde_json::from_value(serde_json::json!({
            "id": "b7", "status": "applied", "rationale": "r", "action": {"type": "close"},
            "items": [
                {"tabId": 1, "outcome": "done"}, {"tabId": 2, "outcome": "skipped_gone"},
                {"tabId": 3, "outcome": "done"}
            ]
        }))
        .unwrap();
        assert_eq!(
            submitted_batch(&b),
            "b7 applied close: 2 done, 1 skipped_gone"
        );
        let b: Batch = serde_json::from_value(serde_json::json!({
            "id": "b8", "status": "pending", "rationale": "r",
            "action": {"type": "bookmark", "folder": "A/B", "close": true},
            "items": [{"tabId": 1, "outcome": null}, {"tabId": 2, "outcome": null}]
        }))
        .unwrap();
        assert_eq!(
            submitted_batch(&b),
            "b8 pending bookmark to \"A/B\" and close: 2 tabs"
        );
    }

    #[test]
    fn snapshot_text_from_fixture() {
        let snap: Snapshot =
            serde_json::from_str(include_str!("../tests/fixtures/snapshot.json")).unwrap();
        let captured = snap.captured_at.unwrap();
        let context = [
            ContextFile {
                heading: "Preferences",
                display_path: "~/.config/tab-triage/AGENTS.md".into(),
                content: Some("Keep JIRA tabs.\n".into()),
            },
            ContextFile {
                heading: "Instance preferences",
                display_path: "~/.config/tab-triage/work/AGENTS.md".into(),
                content: None,
            },
            ContextFile {
                heading: "Agent memory",
                display_path: "~/.config/tab-triage/work/MEMORY.md".into(),
                content: None,
            },
        ];
        let text = snapshot(
            &snap,
            &SnapshotHeader {
                instance: "work",
                browser: "Google Chrome",
            },
            &context,
            0.0,
        );
        let expected = format!(
            "# tab-triage snapshot: instance work (Google Chrome), {}\n{}",
            local_datetime(captured),
            include_str!("../tests/fixtures/snapshot.txt")
        );
        assert_eq!(text, expected);
    }

    #[test]
    fn bookmark_tree() {
        let nodes: Vec<BookmarkNode> = serde_json::from_value(serde_json::json!([
            {"id": "1", "title": "Bookmarks Bar", "path": "Bookmarks Bar", "urlCount": 1, "children": [
                {"id": "3", "title": "Rust", "url": "https://rust-lang.org"}
            ]},
            {"id": "2", "title": "Other Bookmarks", "path": "Other Bookmarks", "urlCount": 0, "children": [
                {"id": "5", "title": "JIRA", "path": "Other Bookmarks/JIRA", "urlCount": 0, "children": []}
            ]}
        ]))
        .unwrap();
        assert_eq!(
            bookmarks(&nodes),
            "Bookmarks Bar (1)\n  - Rust | https://rust-lang.org\nOther Bookmarks (0)\n  Other Bookmarks/JIRA (0)\n"
        );
    }

    #[test]
    fn batch_blocks() {
        let b: Batch = serde_json::from_value(serde_json::json!({
            "id": "b7", "status": "accepted", "resolvedBy": "user", "rationale": "old stuff",
            "action": {"type": "close"}, "originalAction": {"type": "bookmark", "folder": "X"},
            "note": "kept one",
            "items": [
                {"tabId": 101, "title": "A", "url": "https://a", "outcome": "done", "selected": true},
                {"tabId": 102, "title": "B", "url": "https://b", "outcome": "skipped_unselected", "selected": false}
            ]
        }))
        .unwrap();
        assert_eq!(
            batch_block(&b, true),
            "b7 [accepted by user] close: \"old stuff\"\n  edited by user; originally: bookmark to \"X\"\n  note: \"kept one\"\n  101 | A | https://a | done\n  102 | B | https://b | skipped_unselected"
        );
        assert_eq!(
            batch_block(&b, false).lines().last().unwrap(),
            "  102 | B | https://b"
        );
    }

    #[test]
    fn notes_print_in_full() {
        let long = "keep ".repeat(100);
        let b: Batch = serde_json::from_value(serde_json::json!({
            "id": "b2", "status": "rejected", "resolvedBy": "user", "rationale": "r",
            "action": {"type": "close"},
            "note": format!("Keep the design doc.\r\nClose the rest,\tbut not today.\n\n{long}\n"),
            "items": []
        }))
        .unwrap();
        let text = batch_block(&b, true);
        assert_eq!(
            text,
            format!(
                "b2 [rejected by user] close: \"r\"\n  note: \"Keep the design doc.\n         Close the rest, but not today.\n\n         {}\"",
                long.trim_end()
            )
        );
    }

    #[test]
    fn session_block_from_protocol_json() {
        let s: Session = serde_json::from_value(serde_json::json!({
            "id": "s3", "title": null, "createdAt": 0, "endedAt": null, "current": true,
            "counts": {"pending": 1}, "done": true,
            "batches": [{
                "id": "b1", "sessionId": "s3", "mode": "propose", "status": "pending",
                "rationale": "dupes", "action": {"type": "close"}, "originalAction": null,
                "items": [{"tabId": 5, "url": "https://u", "title": "T", "favIconUrl": null,
                           "windowId": 1, "index": 0, "groupId": -1, "selected": true,
                           "outcome": null, "error": null}],
                "note": null, "resolvedBy": null, "createdAt": 0, "resolvedAt": null,
                "undoneAt": null, "undoable": true
            }]
        }))
        .unwrap();
        assert_eq!(
            session_block(&s, 3.0 * HOUR, Rows::All),
            "session s3 (current), started 3h ago: 1 pending\nuser pressed Done\nb1 [pending] close: \"dupes\"\n  5 | T | https://u"
        );
        assert_eq!(
            session_block(&s, 3.0 * HOUR, Rows::Notable),
            "session s3 (current), started 3h ago: 1 pending\nuser pressed Done\nb1 [pending] close: \"dupes\"\n  1 tab"
        );
    }

    fn session_of_three() -> Session {
        let item = |id: i64, outcome: Option<&str>, selected: bool| {
            serde_json::json!({"tabId": id, "title": format!("T{id}"), "url": format!("https://example.com/{id}"),
                               "selected": selected, "outcome": outcome})
        };
        serde_json::from_value(serde_json::json!({
            "id": "s4", "title": "triage", "createdAt": 0, "current": true,
            "counts": {"pending": 1, "accepted": 1, "applied": 1},
            "batches": [
                {"id": "b1", "status": "applied", "resolvedBy": "agent", "rationale": "dupes",
                 "action": {"type": "close"},
                 "items": [item(1, Some("done"), true), item(2, Some("done"), true), item(3, Some("done"), true)]},
                {"id": "b2", "status": "accepted", "resolvedBy": "user", "rationale": "PR #412 merged",
                 "action": {"type": "close"}, "note": "kept the design doc",
                 "items": [item(4, Some("done"), true), item(5, Some("skipped_unselected"), false),
                           item(6, Some("skipped_gone"), true), item(7, Some("done"), true)]},
                {"id": "b3", "status": "pending", "rationale": "reading list",
                 "action": {"type": "bookmark", "folder": "Reading"},
                 "items": [item(8, None, true), item(9, None, false)]}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn session_block_compact() {
        assert_eq!(
            session_block(&session_of_three(), 0.0, Rows::Notable),
            "session s4 \"triage\" (current), started 0m ago: 1 pending, 1 applied, 1 accepted\n\
             b1 [applied by agent] close: \"dupes\"\n  \
             3 tabs: 3 done\n\
             b2 [accepted by user] close: \"PR #412 merged\"\n  \
             note: \"kept the design doc\"\n  \
             4 tabs: 2 done, 1 skipped_gone, 1 skipped_unselected\n  \
             5 | T5 | https://example.com/5 | skipped_unselected\n  \
             6 | T6 | https://example.com/6 | skipped_gone\n\
             b3 [pending] bookmark to \"Reading\": \"reading list\"\n  \
             2 tabs, 1 unselected\n  \
             9 | T9 | https://example.com/9 | unselected"
        );
    }

    #[test]
    fn session_block_full() {
        let text = session_block(&session_of_three(), 0.0, Rows::All);
        assert_eq!(text.lines().filter(|l| l.contains(" | ")).count(), 9);
        assert!(!text.contains("tabs: "), "{text}");
        assert!(
            text.contains("\n  1 | T1 | https://example.com/1 | done\n"),
            "{text}"
        );
        assert!(
            text.ends_with(
                "\n  8 | T8 | https://example.com/8\n  9 | T9 | https://example.com/9 | unselected"
            ),
            "{text}"
        );
    }
}
