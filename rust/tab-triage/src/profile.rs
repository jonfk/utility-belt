//! Best-effort detection of which browser and profile spawned the native host.
//!
//! Every step may fail; failures yield `None` or empty lists, never errors.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::paths::EXTENSION_ID;

/// A Chromium browser we know how to find on disk.
pub struct Browser {
    pub name: &'static str,
    /// Short name appended to an instance name that is already taken.
    pub slug: &'static str,
    /// User data dir relative to `~/Library/Application Support/` (macOS).
    pub macos_dir: &'static str,
    /// User data dir relative to `~` (Linux), if the browser is known there.
    pub linux_dir: Option<&'static str>,
    /// Executable file names on Linux.
    pub linux_exes: &'static [&'static str],
}

/// Longer names first so prefix matching picks the most specific one.
pub const BROWSERS: &[Browser] = &[
    Browser {
        name: "Google Chrome for Testing",
        slug: "chrome-for-testing",
        macos_dir: "Google/Chrome for Testing",
        linux_dir: None,
        linux_exes: &[],
    },
    Browser {
        name: "Google Chrome",
        slug: "chrome",
        macos_dir: "Google/Chrome",
        linux_dir: Some(".config/google-chrome"),
        linux_exes: &["chrome", "google-chrome", "google-chrome-stable"],
    },
    Browser {
        name: "Brave Browser",
        slug: "brave",
        macos_dir: "BraveSoftware/Brave-Browser",
        linux_dir: Some(".config/BraveSoftware/Brave-Browser"),
        linux_exes: &["brave", "brave-browser"],
    },
    Browser {
        name: "Microsoft Edge",
        slug: "edge",
        macos_dir: "Microsoft Edge",
        linux_dir: Some(".config/microsoft-edge"),
        linux_exes: &["msedge", "microsoft-edge"],
    },
    Browser {
        name: "Chromium",
        slug: "chromium",
        macos_dir: "Chromium",
        linux_dir: Some(".config/chromium"),
        linux_exes: &["chromium", "chromium-browser"],
    },
    Browser {
        name: "Vivaldi",
        slug: "vivaldi",
        macos_dir: "Vivaldi",
        linux_dir: None,
        linux_exes: &["vivaldi-bin", "vivaldi"],
    },
    Browser {
        name: "Arc",
        slug: "arc",
        macos_dir: "Arc/User Data",
        linux_dir: None,
        linux_exes: &[],
    },
];

impl Browser {
    /// Default user data dir on this platform.
    pub fn user_data_dir(&self, home: &Path) -> Option<PathBuf> {
        if cfg!(target_os = "macos") {
            Some(
                home.join("Library/Application Support")
                    .join(self.macos_dir),
            )
        } else {
            self.linux_dir.map(|d| home.join(d))
        }
    }
}

/// Instance-name slug, as the extension makes it (`extension/src/lib/slug.ts`):
/// lowercase, `[a-z0-9-]`, other runs become `-`, trimmed of `-`. Accented
/// Latin-1 letters lose their accent, as the extension's NFKD step does.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        let c = match c {
            'à'..='å' => 'a',
            'ç' => 'c',
            'è'..='ë' => 'e',
            'ì'..='ï' => 'i',
            'ñ' => 'n',
            'ò'..='ö' => 'o',
            'ù'..='ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        };
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// Short browser name for disambiguating instance names: `brave` for
/// "Brave Browser", else the slug of the name.
pub fn browser_slug(browser: &str) -> String {
    BROWSERS
        .iter()
        .find(|b| b.name == browser)
        .map(|b| b.slug.to_string())
        .unwrap_or_else(|| slugify(browser))
}

/// The default name for an instance: the slug of its profile name, made
/// unique among `taken` (names of the other connected instances) by appending
/// the browser, then `-2`, `-3`, …. None without a usable profile name.
pub fn suggest_name(
    profile_name: Option<&str>,
    browser: Option<&str>,
    taken: &[String],
) -> Option<String> {
    let base = slugify(profile_name?);
    if base.is_empty() {
        return None;
    }
    let free = |n: &str| !taken.iter().any(|t| t == n);
    if free(&base) {
        return Some(base);
    }
    let with_browser = match browser.map(browser_slug).filter(|b| !b.is_empty()) {
        Some(b) => format!("{base}-{b}"),
        None => base,
    };
    if free(&with_browser) {
        return Some(with_browser);
    }
    (2..)
        .map(|n| format!("{with_browser}-{n}"))
        .find(|n| free(n))
}

/// What the host could find out about its browser and profile.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Detection {
    pub browser: Option<String>,
    pub user_data_dir: Option<PathBuf>,
    pub profile_name: Option<String>,
    pub profile_candidates: Vec<String>,
}

/// Detect from the parent process, narrowing with the signed-in email.
pub fn detect(home: &Path, email: Option<&str>) -> Detection {
    let ppid = std::os::unix::process::parent_id();
    let command = parent_command(ppid).unwrap_or_default();
    let (browser, user_data_dir) = browser_from_command(&command, home);
    let (profile_name, profile_candidates) = match &user_data_dir {
        Some(dir) => profiles(dir, email),
        None => (None, Vec::new()),
    };
    Detection {
        browser,
        user_data_dir,
        profile_name,
        profile_candidates,
    }
}

fn parent_command(ppid: u32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "command=", "-p", &ppid.to_string()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Browser name and user data dir from the browser's command line.
pub fn browser_from_command(command: &str, home: &Path) -> (Option<String>, Option<PathBuf>) {
    let command = command.trim();
    if command.is_empty() {
        return (None, None);
    }
    let known = known_browser(command);
    let name = match known {
        Some(b) => Some(b.name.to_string()),
        None => executable_name(command),
    };
    let dir = match flag_value(command, "--user-data-dir=") {
        Some(d) => Some(expand_tilde(&d, home)),
        None => known.and_then(|b| b.user_data_dir(home)),
    };
    (name, dir)
}

fn known_browser(command: &str) -> Option<&'static Browser> {
    // macOS: ".../<Name>.app/Contents/MacOS/<Name> --flags"
    if let Some(pos) = command.find("/Contents/MacOS/") {
        let rest = &command[pos + "/Contents/MacOS/".len()..];
        return BROWSERS.iter().find(|b| {
            rest.strip_prefix(b.name)
                .is_some_and(|after| after.is_empty() || after.starts_with(' '))
        });
    }
    let exe = executable_name(command)?;
    BROWSERS
        .iter()
        .find(|b| b.linux_exes.contains(&exe.as_str()))
}

/// File name of the executable: on macOS everything after `Contents/MacOS/`
/// up to the first ` --`; otherwise the first word.
fn executable_name(command: &str) -> Option<String> {
    let path = if let Some(pos) = command.find("/Contents/MacOS/") {
        let rest = &command[pos..];
        let end = rest.find(" --").unwrap_or(rest.len());
        &command[..pos + end]
    } else {
        command.split_whitespace().next()?
    };
    Path::new(path.trim())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

/// Value of `--flag=value`; the value runs to the next ` --` or the end.
fn flag_value(command: &str, flag: &str) -> Option<String> {
    let start = command.find(flag)? + flag.len();
    let rest = &command[start..];
    let end = rest.find(" --").unwrap_or(rest.len());
    let v = rest[..end].trim().trim_matches(|c| c == '"' || c == '\'');
    (!v.is_empty()).then(|| v.to_string())
}

fn expand_tilde(p: &str, home: &Path) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(p),
    }
}

/// `(profileName, profileCandidates)` from a user data dir.
pub fn profiles(user_data_dir: &Path, email: Option<&str>) -> (Option<String>, Vec<String>) {
    let Some(cache) = read_info_cache(user_data_dir) else {
        return (None, Vec::new());
    };
    let candidates: Vec<String> = cache.iter().map(|p| p.name.clone()).collect();

    // Narrow to profiles that have the extension installed. Right after the
    // extension is first loaded the browser may not have written that to disk
    // yet, so an empty result means "unknown", not "none": fall back to all.
    let with_ext: Vec<&ProfileInfo> = cache
        .iter()
        .filter(|p| has_extension(&user_data_dir.join(&p.dir)))
        .collect();
    let pool: Vec<&ProfileInfo> = if with_ext.is_empty() {
        cache.iter().collect()
    } else {
        with_ext
    };
    if pool.len() == 1 {
        return (Some(pool[0].name.clone()), candidates);
    }
    if let Some(email) = email.map(str::trim).filter(|e| !e.is_empty()) {
        let matching: Vec<&&ProfileInfo> = pool
            .iter()
            .filter(|p| p.user_name.eq_ignore_ascii_case(email))
            .collect();
        if matching.len() == 1 {
            return (Some(matching[0].name.clone()), candidates);
        }
    }
    (None, candidates)
}

struct ProfileInfo {
    dir: String,
    name: String,
    user_name: String,
}

fn read_info_cache(user_data_dir: &Path) -> Option<Vec<ProfileInfo>> {
    let text = std::fs::read(user_data_dir.join("Local State")).ok()?;
    let state: serde_json::Value = serde_json::from_slice(&text).ok()?;
    let cache = state.get("profile")?.get("info_cache")?.as_object()?;
    Some(
        cache
            .iter()
            .filter(|(dir, _)| !dir.contains('/') && !dir.starts_with('.'))
            .filter_map(|(dir, info)| {
                Some(ProfileInfo {
                    dir: dir.clone(),
                    name: info.get("name")?.as_str()?.to_string(),
                    user_name: info
                        .get("user_name")
                        .and_then(|u| u.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
            })
            .collect(),
    )
}

fn has_extension(profile_dir: &Path) -> bool {
    let needle = EXTENSION_ID.as_bytes();
    ["Preferences", "Secure Preferences"].iter().any(|f| {
        std::fs::read(profile_dir.join(f))
            .map(|bytes| bytes.windows(needle.len()).any(|w| w == needle))
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir()
                .join(format!("tab-triage-profile-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(root: &Path, profiles: &[(&str, &str, &str, bool, &str)]) {
        // (dir, name, user_name, has extension, which prefs file)
        let mut cache = serde_json::Map::new();
        for (dir, name, user, has_ext, file) in profiles {
            cache.insert(
                dir.to_string(),
                serde_json::json!({"name": name, "user_name": user}),
            );
            let pdir = root.join(dir);
            fs::create_dir_all(&pdir).unwrap();
            let body = if *has_ext {
                format!(r#"{{"extensions":{{"settings":{{"{EXTENSION_ID}":{{}}}}}}}}"#)
            } else {
                r#"{"extensions":{"settings":{"aaaa":{}}}}"#.to_string()
            };
            fs::write(pdir.join(file), body).unwrap();
        }
        let state = serde_json::json!({"profile": {"info_cache": cache}});
        fs::write(root.join("Local State"), state.to_string()).unwrap();
    }

    #[test]
    fn single_profile_with_extension_wins() {
        let t = TempDir::new("single");
        fixture(
            &t.0,
            &[
                ("Default", "personal", "me@home.com", false, "Preferences"),
                (
                    "Profile 1",
                    "work",
                    "me@work.com",
                    true,
                    "Secure Preferences",
                ),
            ],
        );
        let (name, cands) = profiles(&t.0, None);
        assert_eq!(name.as_deref(), Some("work"));
        assert_eq!(cands, vec!["personal", "work"]);
    }

    #[test]
    fn email_narrows_between_profiles_with_extension() {
        let t = TempDir::new("email");
        fixture(
            &t.0,
            &[
                ("Default", "personal", "me@home.com", true, "Preferences"),
                ("Profile 1", "work", "Me@Work.com", true, "Preferences"),
                ("Profile 2", "other", "me@work.com", false, "Preferences"),
            ],
        );
        assert_eq!(profiles(&t.0, None).0, None);
        assert_eq!(profiles(&t.0, Some("")).0, None);
        assert_eq!(
            profiles(&t.0, Some("me@work.com")).0.as_deref(),
            Some("work")
        );
        assert_eq!(profiles(&t.0, Some("nobody@x.com")).0, None);
    }

    #[test]
    fn missing_or_broken_local_state_yields_nothing() {
        let t = TempDir::new("broken");
        assert_eq!(profiles(&t.0, None), (None, vec![]));
        fs::write(t.0.join("Local State"), "{not json").unwrap();
        assert_eq!(profiles(&t.0, Some("a@b")), (None, vec![]));
        assert_eq!(
            profiles(Path::new("/nonexistent/tab-triage"), None),
            (None, vec![])
        );
    }

    #[test]
    fn extension_not_on_disk_yet_falls_back_to_all_profiles() {
        // A lone profile is the answer even before the browser records the install.
        let t = TempDir::new("none-one");
        fixture(
            &t.0,
            &[("Default", "personal", "me@home.com", false, "Preferences")],
        );
        assert_eq!(
            profiles(&t.0, None),
            (Some("personal".to_string()), vec!["personal".to_string()])
        );

        // Several profiles: the signed-in account decides, or nothing does.
        let t = TempDir::new("none-two");
        fixture(
            &t.0,
            &[
                ("Default", "work", "me@work.com", false, "Preferences"),
                ("Profile 1", "personal", "me@home.com", false, "Preferences"),
            ],
        );
        assert_eq!(
            profiles(&t.0, Some("me@home.com")).0.as_deref(),
            Some("personal")
        );
        assert_eq!(profiles(&t.0, None).0, None);
    }

    #[test]
    fn slugs_match_the_extension() {
        // Same cases as extension/test/slug.test.ts.
        assert_eq!(slugify("Work"), "work");
        assert_eq!(slugify("Person 1"), "person-1");
        assert_eq!(slugify("  Work / Personal!! "), "work-personal");
        assert_eq!(slugify("Café Été"), "cafe-ete");
        assert_eq!(slugify("a--b"), "a-b");
        assert_eq!(slugify("***"), "");
        assert_eq!(browser_slug("Brave Browser"), "brave");
        assert_eq!(
            browser_slug("Google Chrome for Testing"),
            "chrome-for-testing"
        );
        assert_eq!(browser_slug("Weird Browser"), "weird-browser");
    }

    #[test]
    fn suggested_names_are_unique() {
        let taken = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let brave = Some("Brave Browser");
        assert_eq!(suggest_name(None, brave, &[]), None);
        assert_eq!(suggest_name(Some("!!"), brave, &[]), None);
        assert_eq!(
            suggest_name(Some("Personal"), brave, &taken(&["work"])).as_deref(),
            Some("personal")
        );
        assert_eq!(
            suggest_name(Some("Personal"), brave, &taken(&["personal"])).as_deref(),
            Some("personal-brave")
        );
        assert_eq!(
            suggest_name(
                Some("Personal"),
                brave,
                &taken(&["personal", "personal-brave", "personal-brave-2"])
            )
            .as_deref(),
            Some("personal-brave-3")
        );
        assert_eq!(
            suggest_name(Some("Personal"), None, &taken(&["personal"])).as_deref(),
            Some("personal-2")
        );
    }

    #[test]
    fn browser_from_macos_command_line() {
        let home = Path::new("/Users/me");
        let (name, dir) = browser_from_command(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --flag-switches-begin",
            home,
        );
        assert_eq!(name.as_deref(), Some("Google Chrome"));
        if cfg!(target_os = "macos") {
            assert_eq!(
                dir.unwrap(),
                home.join("Library/Application Support/Google/Chrome")
            );
        }

        let (name, dir) = browser_from_command(
            "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing --user-data-dir=/tmp/my profile --no-first-run",
            home,
        );
        assert_eq!(name.as_deref(), Some("Google Chrome for Testing"));
        assert_eq!(dir.unwrap(), PathBuf::from("/tmp/my profile"));

        let (name, _) = browser_from_command(
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            home,
        );
        assert_eq!(name.as_deref(), Some("Brave Browser"));
    }

    #[test]
    fn browser_from_linux_and_unknown_command_lines() {
        let home = Path::new("/home/me");
        let (name, dir) = browser_from_command("/opt/google/chrome/chrome --type=x", home);
        assert_eq!(name.as_deref(), Some("Google Chrome"));
        if cfg!(not(target_os = "macos")) {
            assert_eq!(dir.unwrap(), home.join(".config/google-chrome"));
        }

        let (name, dir) = browser_from_command("/usr/bin/weird-browser --foo", home);
        assert_eq!(name.as_deref(), Some("weird-browser"));
        assert_eq!(dir, None);

        let (name, dir) = browser_from_command(
            "/Applications/Thing.app/Contents/MacOS/Thing Helper --user-data-dir=~/x",
            home,
        );
        assert_eq!(name.as_deref(), Some("Thing Helper"));
        assert_eq!(dir.unwrap(), home.join("x"));

        assert_eq!(browser_from_command("", home), (None, None));
    }
}
