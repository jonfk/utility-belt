//! `setup`, `uninstall` and `skill`: the embedded extension and skill, the
//! pairing file, and cleanup of the native messaging manifests that older
//! versions wrote.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use include_dir::{Dir, include_dir};

use crate::client::Daemon;
use crate::pairing::{self, Outcome};
use crate::paths::Paths;

static EXTENSION: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/extension/dist");
static SKILL: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/skill/tab-triage");

/// File name of the native messaging host manifest that versions before 0.2
/// wrote; `setup` and `uninstall` delete it.
const LEGACY_MANIFEST: &str = "ca.jonfk.tab_triage.json";

/// User data dirs of the browsers older versions wrote a host manifest for:
/// (macOS, relative to `~/Library/Application Support/`; Linux, relative to `~`).
const LEGACY_BROWSER_DIRS: &[(&str, Option<&str>)] = &[
    ("Google/Chrome for Testing", None),
    ("Google/Chrome", Some(".config/google-chrome")),
    (
        "BraveSoftware/Brave-Browser",
        Some(".config/BraveSoftware/Brave-Browser"),
    ),
    ("Microsoft Edge", Some(".config/microsoft-edge")),
    ("Chromium", Some(".config/chromium")),
    ("Vivaldi", None),
    ("Arc/User Data", None),
];

pub fn skill_md() -> &'static str {
    SKILL
        .get_file("SKILL.md")
        .and_then(|f| f.contents_utf8())
        .unwrap_or("")
}

/// Remove whatever is at `path`: a symlink itself (never its target), a
/// directory tree, or a file. Returns whether something was removed.
fn remove_entry(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path).map(|_| true),
        Ok(_) => fs::remove_file(path).map(|_| true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Replace `dest` with the contents of `dir`; returns the files written.
fn write_dir(dir: &Dir, dest: &Path) -> Result<Vec<PathBuf>> {
    remove_entry(dest).with_context(|| format!("removing {}", dest.display()))?;
    fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
    let mut written = Vec::new();
    write_dir_into(dir, dest, &mut written)?;
    written.sort();
    Ok(written)
}

fn write_dir_into(dir: &Dir, root: &Path, written: &mut Vec<PathBuf>) -> Result<()> {
    for f in dir.files() {
        let p = root.join(f.path());
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&p, f.contents()).with_context(|| format!("writing {}", p.display()))?;
        written.push(p);
    }
    for d in dir.dirs() {
        fs::create_dir_all(root.join(d.path()))?;
        write_dir_into(d, root, written)?;
    }
    Ok(())
}

/// Where older versions may have left a host manifest.
fn legacy_manifests(paths: &Paths) -> Vec<PathBuf> {
    LEGACY_BROWSER_DIRS
        .iter()
        .filter_map(|(macos, linux)| {
            if cfg!(target_os = "macos") {
                Some(paths.home.join("Library/Application Support").join(macos))
            } else {
                linux.map(|d| paths.home.join(d))
            }
        })
        .map(|d| d.join("NativeMessagingHosts").join(LEGACY_MANIFEST))
        .collect()
}

/// Delete the legacy host manifests; one output line per file removed.
fn remove_legacy_manifests(paths: &Paths, out: &mut String) -> Result<()> {
    for p in legacy_manifests(paths) {
        if remove_entry(&p).with_context(|| format!("removing {}", p.display()))? {
            out.push_str(&format!(
                "removed legacy native messaging host manifest {}\n",
                p.display()
            ));
        }
    }
    Ok(())
}

/// Stop a running daemon; one output line if there was one.
fn stop_daemon(paths: &Paths, out: &mut String) -> Result<()> {
    if let Some((daemon, status)) = Daemon::running(paths)? {
        daemon.stop(&status)?;
        out.push_str(&format!(
            "stopped the running daemon (pid {})\n",
            status.pid
        ));
    }
    Ok(())
}

/// Default skill roots: `~/.claude/skills` and `~/.agents/skills` when their
/// parent exists.
fn default_skill_roots(paths: &Paths) -> Vec<PathBuf> {
    [".claude", ".agents"]
        .iter()
        .map(|d| paths.home.join(d))
        .filter(|d| d.is_dir())
        .map(|d| d.join("skills"))
        .collect()
}

pub fn skill_install(paths: &Paths, dirs: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let roots = if dirs.is_empty() {
        default_skill_roots(paths)
    } else {
        dirs.to_vec()
    };
    let mut written = Vec::new();
    for root in roots {
        written.extend(write_dir(&SKILL, &root.join("tab-triage"))?);
    }
    Ok(written)
}

pub fn setup(paths: &Paths, port: Option<u16>) -> Result<String> {
    let mut out = String::new();
    // The daemon reads the pairing file only at start.
    stop_daemon(paths, &mut out)?;

    let pairing_path = paths.pairing_file();
    let (pairing, outcome) = pairing::plan(pairing::read(&pairing_path), port)?;

    let ext_dir = paths.extension_dir();
    let ext_files = write_dir(&EXTENSION, &ext_dir)?;
    pairing::write(&pairing_path, &pairing)?;
    out.push_str(&format!(
        "extension: {} ({} files)\n",
        ext_dir.display(),
        ext_files.len()
    ));
    let what = match &outcome {
        Outcome::Created => "created".to_string(),
        Outcome::Kept => "kept the existing secret and port".to_string(),
        Outcome::PortChanged { from } => format!("kept the secret, port changed from {from}"),
        Outcome::Replaced { reason } => {
            format!("the existing file was unusable ({reason}); wrote a new secret")
        }
    };
    out.push_str(&format!(
        "pairing: {} (port {}; {what})\n",
        pairing_path.display(),
        pairing.port
    ));

    remove_legacy_manifests(paths, &mut out)?;

    let skill_files = skill_install(paths, &[])?;
    if skill_files.is_empty() {
        out.push_str("skill: neither ~/.claude nor ~/.agents exists; not installed\n");
    }
    for f in &skill_files {
        out.push_str(&format!("skill: {}\n", f.display()));
    }

    out.push_str(&format!(
        "\nManual steps, once per browser profile:\n\
         1. open chrome://extensions\n\
         2. enable Developer mode (it must stay on)\n\
         3. click \"Load unpacked\" and choose {}\n   \
            (if tab-triage is already loaded, press its reload button instead)\n\
         4. name the profile on the page that opens (\"Name this profile\")\n\
         \n\
         The extension connects to a daemon that tab-triage commands start on \
         127.0.0.1:{}; the browser never starts a program.\n",
        ext_dir.display(),
        pairing.port
    ));
    Ok(out)
}

pub fn uninstall(paths: &Paths) -> Result<String> {
    let mut out = String::new();
    stop_daemon(paths, &mut out)?;
    remove_legacy_manifests(paths, &mut out)?;
    let ext = paths.extension_dir();
    if remove_entry(&ext)? {
        out.push_str(&format!("removed {}\n", ext.display()));
    }
    for root in default_skill_roots(paths) {
        let p = root.join("tab-triage");
        if remove_entry(&p)? {
            out.push_str(&format!("removed {}\n", p.display()));
        }
    }
    // The snapshot cache lists the URL of every tab the agent last saw, and
    // the daemon log sits beside it: neither should outlive the tool.
    let state = paths.state_dir();
    if remove_entry(&state)? {
        out.push_str(&format!("removed {}\n", state.display()));
    }
    if out.is_empty() {
        out.push_str("nothing to remove\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct TempHome(PathBuf);
    impl TempHome {
        fn new(tag: &str) -> Self {
            // Short, so the daemon socket path stays under the unix limit.
            let p = PathBuf::from(format!("/tmp/tti-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn paths(&self) -> Paths {
            Paths {
                home: self.0.clone(),
            }
        }
    }
    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn skill_install_replaces_symlink_without_writing_through_it() {
        let h = TempHome::new("skill");
        let paths = h.paths();
        let target = h.0.join("repo-skill");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("SKILL.md"), "mine").unwrap();
        let skills = h.0.join(".claude/skills");
        fs::create_dir_all(&skills).unwrap();
        std::os::unix::fs::symlink(&target, skills.join("tab-triage")).unwrap();

        let written = skill_install(&paths, &[]).unwrap();
        assert!(written.contains(&skills.join("tab-triage/SKILL.md")));
        assert!(
            !fs::symlink_metadata(skills.join("tab-triage"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), "mine");
        assert_eq!(
            fs::read_to_string(skills.join("tab-triage/SKILL.md")).unwrap(),
            skill_md()
        );
        // ~/.agents does not exist, so nothing was written there.
        assert!(!h.0.join(".agents").exists());
    }

    #[test]
    fn setup_and_uninstall_round_trip() {
        let h = TempHome::new("setup");
        let paths = h.paths();
        fs::create_dir_all(h.0.join(".agents")).unwrap();
        let legacy = legacy_manifests(&paths).remove(0);
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, "{}").unwrap();

        let out = setup(&paths, Some(40001)).unwrap();
        assert!(out.contains("Load unpacked"), "{out}");
        assert!(out.contains("reload button"), "{out}");
        assert!(out.contains("Name this profile"), "{out}");
        assert!(out.contains("(port 40001; created)"), "{out}");
        assert!(
            out.contains(&format!(
                "removed legacy native messaging host manifest {}",
                legacy.display()
            )),
            "{out}"
        );
        assert!(!legacy.exists());
        assert!(paths.extension_dir().join("manifest.json").is_file());
        assert!(h.0.join(".agents/skills/tab-triage/SKILL.md").is_file());
        let first = pairing::read(&paths.pairing_file()).unwrap().unwrap();
        assert_eq!(first.port, 40001);
        let mode = fs::metadata(paths.pairing_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        // Rerunning keeps the secret and port, even though the extension
        // directory is rewritten.
        let out = setup(&paths, None).unwrap();
        assert!(out.contains("kept the existing secret and port"), "{out}");
        assert!(!out.contains("legacy"), "{out}");
        assert_eq!(
            pairing::read(&paths.pairing_file()).unwrap(),
            Some(first.clone())
        );
        let out = setup(&paths, Some(40002)).unwrap();
        assert!(out.contains("port changed from 40001"), "{out}");
        let second = pairing::read(&paths.pairing_file()).unwrap().unwrap();
        assert_eq!((second.port, second.secret), (40002, first.secret));

        fs::write(&legacy, "{}").unwrap();
        fs::create_dir_all(paths.snapshots_dir()).unwrap();
        fs::write(paths.snapshots_dir().join("abc.json"), "{}").unwrap();
        fs::write(paths.daemon_log(), "log\n").unwrap();
        let prefs = paths.global_agents();
        fs::create_dir_all(prefs.parent().unwrap()).unwrap();
        fs::write(&prefs, "keep me\n").unwrap();
        let out = uninstall(&paths).unwrap();
        assert!(
            out.contains("removed legacy native messaging host manifest"),
            "{out}"
        );
        assert!(!legacy.exists());
        assert!(!paths.extension_dir().exists());
        assert!(!h.0.join(".agents/skills/tab-triage").exists());
        assert!(!paths.state_dir().exists());
        assert!(
            out.contains(&format!("removed {}", paths.state_dir().display())),
            "{out}"
        );
        assert!(prefs.is_file(), "preference files are the user's and stay");
        assert_eq!(uninstall(&paths).unwrap(), "nothing to remove\n");
    }
}
