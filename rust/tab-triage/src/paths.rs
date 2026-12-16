//! Every on-disk location, resolved from `HOME` so tests can redirect it.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

pub const EXTENSION_ID: &str = "ihmponcgnbngijahkglpbjdnlcgjiaah";
pub const HOST_NAME: &str = "ca.jonfk.tab_triage";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn allowed_origin() -> String {
    format!("chrome-extension://{EXTENSION_ID}/")
}

pub fn home() -> Result<PathBuf> {
    match std::env::var_os("HOME") {
        Some(h) if !h.is_empty() => Ok(PathBuf::from(h)),
        _ => bail!("HOME is not set"),
    }
}

/// Paths derived from one home directory.
#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        Ok(Self { home: home()? })
    }

    pub fn run_dir(&self) -> PathBuf {
        self.home.join(".local/state/tab-triage/run")
    }

    /// What the last `snapshot` showed, per instance id (for `batch.submit`'s `expect`).
    pub fn snapshots_dir(&self) -> PathBuf {
        self.home.join(".local/state/tab-triage/snapshots")
    }

    pub fn extension_dir(&self) -> PathBuf {
        self.home.join(".local/share/tab-triage/extension")
    }

    pub fn config_dir(&self) -> PathBuf {
        self.home.join(".config/tab-triage")
    }

    pub fn global_agents(&self) -> PathBuf {
        self.config_dir().join("AGENTS.md")
    }

    pub fn instance_dir(&self, instance: &str) -> PathBuf {
        self.config_dir().join(instance)
    }

    pub fn instance_agents(&self, instance: &str) -> PathBuf {
        self.instance_dir(instance).join("AGENTS.md")
    }

    pub fn instance_memory(&self, instance: &str) -> PathBuf {
        self.instance_dir(instance).join("MEMORY.md")
    }

    /// `~/...` form for display.
    pub fn tilde(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        }
    }
}
