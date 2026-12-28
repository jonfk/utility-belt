//! Typed views of extension results, for text rendering. Every field is
//! lenient (defaults when missing) so a slightly different payload still
//! renders; `--json` always prints the raw value.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Snapshot {
    pub captured_at: Option<f64>,
    pub windows: Vec<Window>,
    pub groups: Vec<Group>,
    pub tabs: Vec<Tab>,
    pub duplicates: Vec<Vec<i64>>,
    pub session: Option<SessionSummary>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Window {
    pub id: i64,
    pub focused: bool,
    pub state: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub incognito: bool,
    pub tab_count: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Group {
    pub id: i64,
    pub window_id: i64,
    pub title: Option<String>,
    pub color: Option<String>,
    pub collapsed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Tab {
    pub id: i64,
    pub window_id: i64,
    pub index: i64,
    pub group_id: i64,
    pub url: Option<String>,
    pub title: Option<String>,
    pub pinned: bool,
    pub active: bool,
    pub audible: bool,
    pub discarded: bool,
    pub incognito: bool,
    /// `"unloaded" | "loading" | "complete"`, or None when the browser gave none.
    pub status: Option<String>,
    pub last_accessed: Option<f64>,
    pub created_at: Option<f64>,
    pub created_at_source: Option<String>,
    pub opened_from_url: Option<String>,
    pub opened_from_title: Option<String>,
    pub visit_count: Option<u64>,
    /// Paths of the bookmark folders that already hold this tab's URL.
    pub bookmarked_in: Vec<String>,
}

impl Default for Tab {
    fn default() -> Self {
        Self {
            id: 0,
            window_id: 0,
            index: 0,
            group_id: -1,
            url: None,
            title: None,
            pinned: false,
            active: false,
            audible: false,
            discarded: false,
            incognito: false,
            status: None,
            last_accessed: None,
            created_at: None,
            created_at_source: None,
            opened_from_url: None,
            opened_from_title: None,
            visit_count: None,
            bookmarked_in: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionSummary {
    pub id: String,
    pub title: Option<String>,
    pub created_at: Option<f64>,
    pub ended_at: Option<f64>,
    pub current: bool,
    pub counts: BTreeMap<String, u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Session {
    #[serde(flatten)]
    pub summary: SessionSummary,
    pub batches: Vec<Batch>,
    pub done: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Batch {
    pub id: String,
    pub mode: Option<String>,
    pub status: String,
    pub rationale: String,
    pub action: Value,
    pub original_action: Option<Value>,
    pub items: Vec<Item>,
    pub note: Option<String>,
    pub resolved_by: Option<String>,
    pub expired_reason: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    #[serde(default)]
    pub tab_id: i64,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default = "yes")]
    pub selected: bool,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BookmarkNode {
    pub title: String,
    pub path: Option<String>,
    pub url_count: Option<u64>,
    pub url: Option<String>,
    pub children: Vec<BookmarkNode>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Content {
    pub tab_id: i64,
    pub url: Option<String>,
    pub title: Option<String>,
    pub text: String,
    pub total_chars: Option<u64>,
    pub truncated: bool,
    pub loaded: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WaitResult {
    pub reason: String,
    pub session: Session,
}
