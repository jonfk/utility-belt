//! What the last `snapshot` showed for each instance, so `apply` and `propose`
//! can send `batch.submit`'s `expect` and the extension can refuse to act on
//! tabs that changed since.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::client::is_safe_segment;
use crate::paths::Paths;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SnapshotCache {
    pub browser_run: Option<String>,
    pub captured_at: Option<f64>,
    /// Tab id (as a string, like the protocol's `expect.urls`) → URL.
    pub urls: BTreeMap<String, String>,
}

impl SnapshotCache {
    /// The parts of a raw `snapshot` result that `expect` needs.
    pub fn from_snapshot(v: &Value) -> Self {
        let urls = v
            .get("tabs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| {
                let id = t.get("id")?.as_i64()?;
                let url = t.get("url")?.as_str()?;
                Some((id.to_string(), url.to_string()))
            })
            .collect();
        Self {
            browser_run: v
                .get("browserRun")
                .and_then(Value::as_str)
                .map(str::to_string),
            captured_at: v.get("capturedAt").and_then(Value::as_f64),
            urls,
        }
    }

    /// `expect` for submitting `batches`: the browser run, and the URL of
    /// every tab id the batches name that the snapshot showed.
    pub fn expect_for(&self, batches: &[Value]) -> Value {
        let mut urls = Map::new();
        for id in batches
            .iter()
            .filter_map(|b| b.get("tabs").and_then(Value::as_array))
            .flatten()
            .filter_map(Value::as_i64)
        {
            let key = id.to_string();
            if let Some(url) = self.urls.get(&key) {
                urls.insert(key, json!(url));
            }
        }
        let mut expect = json!({"urls": urls});
        if let Some(run) = &self.browser_run {
            expect["browserRun"] = json!(run);
        }
        expect
    }
}

fn cache_path(paths: &Paths, instance_id: &str) -> Option<PathBuf> {
    is_safe_segment(instance_id).then(|| paths.snapshots_dir().join(format!("{instance_id}.json")))
}

/// Write the cache for an instance atomically (temp file + rename).
pub fn save(paths: &Paths, instance_id: &str, cache: &SnapshotCache) -> Result<()> {
    let Some(path) = cache_path(paths, instance_id) else {
        bail!("instance id {instance_id:?} is not usable as a file name");
    };
    let dir = paths.snapshots_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let tmp = dir.join(format!(".{instance_id}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(cache)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("renaming to {}", path.display()))
}

/// The cache for an instance, if a snapshot of it was taken and is readable.
/// How long after its last snapshot an instance still counts as in use.
const RECENT: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// Ids of the instances snapshotted in the last week: the profiles the user
/// is working with, which a command that names no instance waits for after a
/// daemon start.
pub fn recent_instances(paths: &Paths) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(paths.snapshots_dir()) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < RECENT)
        })
        .filter_map(|e| {
            let p = e.path();
            (p.extension()? == "json").then(|| p.file_stem()?.to_str().map(str::to_string))?
        })
        .collect()
}

pub fn load(paths: &Paths, instance_id: &str) -> Option<SnapshotCache> {
    let text = std::fs::read(cache_path(paths, instance_id)?).ok()?;
    serde_json::from_slice(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> Value {
        json!({
            "capturedAt": 1797430000000u64,
            "browserRun": "run-1",
            "tabs": [
                {"id": 101, "url": "https://a.com/#x"},
                {"id": 102, "url": "https://b.com/"},
                {"id": 103}
            ]
        })
    }

    #[test]
    fn cache_from_snapshot() {
        let c = SnapshotCache::from_snapshot(&snap());
        assert_eq!(c.browser_run.as_deref(), Some("run-1"));
        assert_eq!(c.captured_at, Some(1797430000000.0));
        assert_eq!(
            c.urls.into_iter().collect::<Vec<_>>(),
            vec![
                ("101".to_string(), "https://a.com/#x".to_string()),
                ("102".to_string(), "https://b.com/".to_string())
            ]
        );
        assert_eq!(
            SnapshotCache::from_snapshot(&json!({})),
            SnapshotCache::default()
        );
    }

    #[test]
    fn expect_names_exactly_the_submitted_tabs() {
        let c = SnapshotCache::from_snapshot(&snap());
        let batches = [
            json!({"rationale": "r", "action": {"type": "close"}, "tabs": [102, 999]}),
            json!({"rationale": "r", "action": {"type": "update_group", "groupId": 1, "title": "x"}}),
        ];
        assert_eq!(
            c.expect_for(&batches),
            json!({"browserRun": "run-1", "urls": {"102": "https://b.com/"}})
        );
        let no_run = SnapshotCache {
            browser_run: None,
            ..c
        };
        assert_eq!(no_run.expect_for(&batches[1..]), json!({"urls": {}}));
    }

    #[test]
    fn save_and_load_round_trip() {
        let home = std::env::temp_dir().join(format!("tab-triage-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let paths = Paths { home: home.clone() };
        assert_eq!(load(&paths, "abc"), None);
        let c = SnapshotCache::from_snapshot(&snap());
        save(&paths, "abc", &c).unwrap();
        assert_eq!(load(&paths, "abc"), Some(c.clone()));
        let mode = std::fs::metadata(paths.snapshots_dir())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(
            std::fs::read_dir(paths.snapshots_dir()).unwrap().count(),
            1,
            "no temp file left behind"
        );
        assert!(save(&paths, "../x", &c).is_err());
        assert_eq!(load(&paths, "../x"), None);
        let _ = std::fs::remove_dir_all(&home);
    }
}
