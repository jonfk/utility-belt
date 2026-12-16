//! `setup`, `uninstall` and `skill`: the embedded extension and skill, and
//! the native messaging host manifests.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use include_dir::{Dir, include_dir};
use serde_json::json;

use crate::paths::{HOST_NAME, Paths, allowed_origin};
use crate::profile::BROWSERS;

static EXTENSION: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/extension/dist");
static SKILL: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/skill/tab-triage");

pub fn skill_md() -> &'static str {
    SKILL
        .get_file("SKILL.md")
        .and_then(|f| f.contents_utf8())
        .unwrap_or("")
}

fn manifest_file_name() -> String {
    format!("{HOST_NAME}.json")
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

/// Directories that receive the host manifest: `NativeMessagingHosts/`
/// under every known browser's existing user data dir, plus extras.
fn manifest_dirs(paths: &Paths, extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = BROWSERS
        .iter()
        .filter_map(|b| b.user_data_dir(&paths.home))
        .filter(|d| d.is_dir())
        .map(|d| d.join("NativeMessagingHosts"))
        .collect();
    dirs.extend(extra.iter().cloned());
    dirs.dedup();
    dirs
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

pub fn setup(paths: &Paths, extra_manifest_dirs: &[PathBuf]) -> Result<String> {
    let mut out = String::new();
    let exe = std::env::current_exe().context("locating the current executable")?;
    let exe = exe.canonicalize().unwrap_or(exe);

    let ext_dir = paths.extension_dir();
    let ext_files = write_dir(&EXTENSION, &ext_dir)?;
    out.push_str(&format!(
        "extension: {} ({} files)\n",
        ext_dir.display(),
        ext_files.len()
    ));

    let manifest = json!({
        "name": HOST_NAME,
        "description": "tab-triage native messaging host",
        "path": exe,
        "type": "stdio",
        "allowed_origins": [allowed_origin()],
    });
    let text = serde_json::to_string_pretty(&manifest)? + "\n";
    let dirs = manifest_dirs(paths, extra_manifest_dirs);
    if dirs.is_empty() {
        out.push_str("host manifest: no browser user data dir found; nothing written\n");
    }
    for dir in &dirs {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let p = dir.join(manifest_file_name());
        fs::write(&p, &text).with_context(|| format!("writing {}", p.display()))?;
        out.push_str(&format!("host manifest: {}\n", p.display()));
    }

    let skill_files = skill_install(paths, &[])?;
    if skill_files.is_empty() {
        out.push_str("skill: neither ~/.claude nor ~/.agents exists; not installed\n");
    }
    for f in &skill_files {
        out.push_str(&format!("skill: {}\n", f.display()));
    }

    if exe.to_string_lossy().contains("/target/") {
        out.push_str(&format!(
            "\nwarning: the host manifest points at a build artifact ({}); \
             it breaks when that build directory changes. Install the binary \
             (e.g. `cargo install --path .`) and run setup again.\n",
            exe.display()
        ));
    }

    out.push_str(&format!(
        "\nManual step, once per browser profile:\n\
         1. open chrome://extensions\n\
         2. enable Developer mode\n\
         3. click \"Load unpacked\" and choose {}\n",
        ext_dir.display()
    ));
    Ok(out)
}

pub fn uninstall(paths: &Paths, extra_manifest_dirs: &[PathBuf]) -> Result<String> {
    let mut removed = Vec::new();
    for dir in manifest_dirs(paths, extra_manifest_dirs) {
        let p = dir.join(manifest_file_name());
        if remove_entry(&p)? {
            removed.push(p);
        }
    }
    let ext = paths.extension_dir();
    if remove_entry(&ext)? {
        removed.push(ext);
    }
    for root in default_skill_roots(paths) {
        let p = root.join("tab-triage");
        if remove_entry(&p)? {
            removed.push(p);
        }
    }
    if removed.is_empty() {
        return Ok("nothing to remove\n".into());
    }
    Ok(removed
        .iter()
        .map(|p| format!("removed {}\n", p.display()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempHome(PathBuf);
    impl TempHome {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir()
                .join(format!("tab-triage-install-{tag}-{}", std::process::id()));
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
        let extra = h.0.join("custom-hosts");
        let out = setup(&paths, std::slice::from_ref(&extra)).unwrap();
        let manifest_path = extra.join("ca.jonfk.tab_triage.json");
        assert!(out.contains(&manifest_path.display().to_string()), "{out}");
        assert!(out.contains("Load unpacked"));
        let m: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(m["name"], "ca.jonfk.tab_triage");
        assert_eq!(m["type"], "stdio");
        assert_eq!(
            m["allowed_origins"],
            json!(["chrome-extension://ihmponcgnbngijahkglpbjdnlcgjiaah/"])
        );
        assert!(Path::new(m["path"].as_str().unwrap()).is_absolute());
        assert!(paths.extension_dir().join("manifest.json").is_file());
        assert!(h.0.join(".agents/skills/tab-triage/SKILL.md").is_file());

        let out = uninstall(&paths, std::slice::from_ref(&extra)).unwrap();
        assert!(out.contains("removed"), "{out}");
        assert!(!manifest_path.exists());
        assert!(!paths.extension_dir().exists());
        assert!(!h.0.join(".agents/skills/tab-triage").exists());
        assert_eq!(uninstall(&paths, &[extra]).unwrap(), "nothing to remove\n");
    }
}
