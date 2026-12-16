//! Every on-disk location, resolved from `HOME` so tests can redirect it.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

pub const EXTENSION_ID: &str = "ihmponcgnbngijahkglpbjdnlcgjiaah";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The port the pairing file gets when `setup` creates it.
pub const DEFAULT_PORT: u16 = 47821;

/// The `Origin` header the daemon accepts on its WebSocket.
pub fn allowed_origin() -> String {
    format!("chrome-extension://{EXTENSION_ID}")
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

    pub fn state_dir(&self) -> PathBuf {
        self.home.join(".local/state/tab-triage")
    }

    pub fn run_dir(&self) -> PathBuf {
        self.state_dir().join("run")
    }

    pub fn daemon_socket(&self) -> PathBuf {
        self.run_dir().join("daemon.sock")
    }

    pub fn daemon_log(&self) -> PathBuf {
        self.state_dir().join("daemon.log")
    }

    /// What the last `snapshot` showed, per instance id (for `batch.submit`'s `expect`).
    pub fn snapshots_dir(&self) -> PathBuf {
        self.state_dir().join("snapshots")
    }

    pub fn extension_dir(&self) -> PathBuf {
        self.home.join(".local/share/tab-triage/extension")
    }

    pub fn pairing_file(&self) -> PathBuf {
        self.extension_dir().join("pairing.json")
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
