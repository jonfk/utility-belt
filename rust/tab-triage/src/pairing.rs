//! The pairing file: the port the daemon listens on and the secret both sides
//! prove they hold. Lives in the unpacked extension directory, mode 0600.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::auth;
use crate::paths::DEFAULT_PORT;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing {
    pub port: u16,
    pub secret: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Wire {
    port: u16,
    secret: String,
}

impl Pairing {
    pub fn generate(port: u16) -> Result<Self> {
        Ok(Self {
            port,
            secret: auth::random_bytes::<32>()?,
        })
    }

    pub fn parse(text: &str) -> Result<Self> {
        let w: Wire =
            serde_json::from_str(text).context("not a JSON object with port and secret")?;
        if w.port == 0 {
            bail!("port must be 1-65535");
        }
        let secret = auth::hex_decode(&w.secret)
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .filter(|_| w.secret.len() == 64)
            .context("secret must be 64 hex chars")?;
        Ok(Self {
            port: w.port,
            secret,
        })
    }

    pub fn to_json(&self) -> String {
        let w = Wire {
            port: self.port,
            secret: auth::hex_encode(&self.secret),
        };
        serde_json::to_string(&w).expect("serializable") + "\n"
    }
}

/// Read and validate. `Ok(None)` when the file does not exist.
pub fn read(path: &Path) -> Result<Option<Pairing>> {
    match fs::read_to_string(path) {
        Ok(text) => Pairing::parse(&text)
            .map(Some)
            .with_context(|| format!("invalid pairing file {}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Write with mode 0600, replacing the file atomically so the extension never
/// reads half of it.
pub fn write(path: &Path, p: &Pairing) -> Result<()> {
    let dir = path
        .parent()
        .context("pairing file has no parent directory")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(".pairing.json.tmp");
    let _ = fs::remove_file(&tmp);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    f.write_all(p.to_json().as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// What `setup` decided about the pairing file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Created,
    Kept,
    PortChanged {
        from: u16,
    },
    /// The existing file was unreadable; a new secret was made.
    Replaced {
        reason: String,
    },
}

/// The pairing `setup` should write: the existing one (port changed if asked),
/// or a fresh one on `DEFAULT_PORT` (or `port`).
pub fn plan(existing: Result<Option<Pairing>>, port: Option<u16>) -> Result<(Pairing, Outcome)> {
    match existing {
        Ok(Some(mut p)) => match port {
            Some(port) if port != p.port => {
                let from = p.port;
                p.port = port;
                Ok((p, Outcome::PortChanged { from }))
            }
            _ => Ok((p, Outcome::Kept)),
        },
        Ok(None) => Ok((
            Pairing::generate(port.unwrap_or(DEFAULT_PORT))?,
            Outcome::Created,
        )),
        Err(e) => Ok((
            Pairing::generate(port.unwrap_or(DEFAULT_PORT))?,
            Outcome::Replaced {
                reason: format!("{e:#}"),
            },
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn parse_and_serialize() {
        let p = Pairing::parse(&format!(r#"{{"port": 47821, "secret": "{SECRET}"}}"#)).unwrap();
        assert_eq!(p.port, 47821);
        assert_eq!(p.secret[31], 0x1f);
        assert_eq!(
            p.to_json(),
            format!("{{\"port\":47821,\"secret\":\"{SECRET}\"}}\n")
        );
        assert_eq!(Pairing::parse(&p.to_json()).unwrap(), p);
    }

    #[test]
    fn invalid_files_are_rejected() {
        for bad in [
            "".to_string(),
            "{}".to_string(),
            format!(r#"{{"port": 0, "secret": "{SECRET}"}}"#),
            format!(r#"{{"port": 70000, "secret": "{SECRET}"}}"#),
            r#"{"port": 1, "secret": "abcd"}"#.to_string(),
            format!(r#"{{"port": 1, "secret": "{}zz"}}"#, &SECRET[..62]),
        ] {
            assert!(Pairing::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn plan_keeps_or_creates() {
        let existing = Pairing {
            port: 5000,
            secret: [7; 32],
        };
        let (p, o) = plan(Ok(Some(existing.clone())), None).unwrap();
        assert_eq!((p, o), (existing.clone(), Outcome::Kept));
        let (p, o) = plan(Ok(Some(existing.clone())), Some(5000)).unwrap();
        assert_eq!((p, o), (existing.clone(), Outcome::Kept));
        let (p, o) = plan(Ok(Some(existing.clone())), Some(6000)).unwrap();
        assert_eq!(p.port, 6000);
        assert_eq!(p.secret, existing.secret);
        assert_eq!(o, Outcome::PortChanged { from: 5000 });

        let (p, o) = plan(Ok(None), None).unwrap();
        assert_eq!((p.port, o), (DEFAULT_PORT, Outcome::Created));
        assert_ne!(p.secret, [0; 32]);
        let (p, _) = plan(Ok(None), Some(6001)).unwrap();
        assert_eq!(p.port, 6001);
        let (p, o) = plan(Err(anyhow::anyhow!("broken")), None).unwrap();
        assert_eq!(p.port, DEFAULT_PORT);
        assert!(matches!(o, Outcome::Replaced { .. }));
    }

    #[test]
    fn write_is_private_and_readable() {
        let dir = std::env::temp_dir().join(format!("tab-triage-pairing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("pairing.json");
        assert_eq!(read(&path).unwrap(), None);
        let p = Pairing::generate(1234).unwrap();
        write(&path, &p).unwrap();
        // Overwrite keeps 0600 too.
        write(&path, &p).unwrap();
        assert_eq!(read(&path).unwrap(), Some(p));
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::write(&path, "nope").unwrap();
        assert!(read(&path).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
