//! CLI side of the socket: requests, instance discovery and selection.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::paths::Paths;

/// An error response from the host or extension.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// Send one request and return its `result`, or the error as `RpcError`.
pub fn call(sock: &Path, method: &str, params: Value) -> Result<Value> {
    let stream =
        UnixStream::connect(sock).with_context(|| format!("connecting to {}", sock.display()))?;
    call_on(stream, method, params)
}

fn call_on(mut stream: UnixStream, method: &str, params: Value) -> Result<Value> {
    let mut line = serde_json::to_string(&json!({"id": 1, "method": method, "params": params}))?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    if reply.trim().is_empty() {
        bail!("the native host closed the connection without answering");
    }
    let mut v: Value = serde_json::from_str(reply.trim()).context("parsing host reply")?;
    if let Some(err) = v.get("error") {
        let err: RpcError = serde_json::from_value(err.clone()).unwrap_or(RpcError {
            code: "internal".into(),
            message: err.to_string(),
        });
        return Err(err.into());
    }
    Ok(v.get_mut("result").map(Value::take).unwrap_or(Value::Null))
}

#[derive(Debug, Clone, Default, Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct InstanceInfo {
    pub instance_id: String,
    pub name: Option<String>,
    pub browser: Option<String>,
    pub profile_name: Option<String>,
    pub extension_version: Option<String>,
    pub host_version: Option<String>,
    pub pid: Option<u64>,
}

impl InstanceInfo {
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or("(unnamed)")
    }

    /// Directory name for per-instance context files: the instance name.
    /// None while the instance has no name (or one that is not a safe single
    /// path segment): a folder made under some stand-in key would be orphaned
    /// the moment the instance names itself.
    pub fn key(&self) -> Option<String> {
        self.name
            .as_deref()
            .filter(|n| is_safe_segment(n))
            .map(str::to_string)
    }
}

pub fn is_safe_segment(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains('/') && !s.contains('\0')
}

#[derive(Debug, Clone)]
pub struct Instance {
    pub socket: PathBuf,
    pub info: InstanceInfo,
}

/// Every reachable instance. Sockets that refuse connections are stale and
/// are deleted. Hosts that answer `whoami` with an error are reported on
/// stderr and skipped.
pub fn discover(paths: &Paths) -> Vec<Instance> {
    discover_except(paths, None, None)
}

/// `discover`, skipping the socket `skip` (a host's own) and bounding each
/// `whoami` exchange by `timeout`, so a hung peer cannot stall the caller.
pub fn discover_except(
    paths: &Paths,
    skip: Option<&Path>,
    timeout: Option<Duration>,
) -> Vec<Instance> {
    let Ok(entries) = std::fs::read_dir(paths.run_dir()) else {
        return Vec::new();
    };
    let mut socks: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "sock"))
        .collect();
    socks.sort();
    let mut out = Vec::new();
    for sock in socks {
        if skip.is_some_and(|s| s == sock) {
            continue;
        }
        let stream = match UnixStream::connect(&sock) {
            Ok(s) => s,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                ) =>
            {
                let _ = std::fs::remove_file(&sock);
                continue;
            }
            Err(e) => {
                eprintln!("note: skipping {}: {e}", sock.display());
                continue;
            }
        };
        if timeout.is_some()
            && let Err(e) = stream
                .set_read_timeout(timeout)
                .and_then(|()| stream.set_write_timeout(timeout))
        {
            eprintln!("note: skipping {}: {e}", sock.display());
            continue;
        }
        match call_on(stream, "whoami", json!({}))
            .and_then(|v| serde_json::from_value::<InstanceInfo>(v).map_err(Into::into))
        {
            Ok(info) => out.push(Instance { socket: sock, info }),
            Err(e) => eprintln!("note: skipping {}: {e:#}", sock.display()),
        }
    }
    out
}

/// Pick the instance a command should talk to.
pub fn select<'a>(instances: &'a [Instance], want: Option<&str>) -> Result<&'a Instance> {
    let Some(want) = want else {
        return match instances {
            [] => Err(no_instances()),
            [one] => Ok(one),
            many => Err(anyhow!(
                "several instances are connected; pick one with --instance:\n{}",
                list(many.iter())
            )),
        };
    };
    let exact: Vec<&Instance> = instances
        .iter()
        .filter(|i| i.info.name.as_deref() == Some(want))
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    if exact.len() > 1 {
        bail!(
            "several instances are named {want:?}; use an instance id prefix:\n{}",
            list(exact.into_iter())
        );
    }
    let prefixed: Vec<&Instance> = instances
        .iter()
        .filter(|i| {
            i.info.name.as_deref().is_some_and(|n| n.starts_with(want))
                || i.info.instance_id.starts_with(want)
        })
        .collect();
    match prefixed.as_slice() {
        [one] => Ok(one),
        [] if instances.is_empty() => Err(no_instances()),
        [] => bail!(
            "no instance matches {want:?}; connected:\n{}",
            list(instances.iter())
        ),
        many => bail!(
            "{want:?} matches several instances:\n{}",
            list(many.iter().copied())
        ),
    }
}

fn no_instances() -> anyhow::Error {
    anyhow!(
        "no tab-triage instance is connected: the browser must be running with the tab-triage \
         extension loaded (run `tab-triage setup` to install it)"
    )
}

fn list<'a>(it: impl Iterator<Item = &'a Instance>) -> String {
    it.map(|i| {
        format!(
            "  {} ({}, profile {}, id {})",
            i.info.display_name(),
            i.info.browser.as_deref().unwrap_or("unknown browser"),
            i.info.profile_name.as_deref().unwrap_or("unknown"),
            i.info.instance_id
        )
    })
    .collect::<Vec<_>>()
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst(name: Option<&str>, id: &str) -> Instance {
        Instance {
            socket: PathBuf::from(format!("/tmp/{id}.sock")),
            info: InstanceInfo {
                instance_id: id.into(),
                name: name.map(Into::into),
                ..Default::default()
            },
        }
    }

    #[test]
    fn selection_without_flag() {
        assert!(
            select(&[], None)
                .unwrap_err()
                .to_string()
                .contains("tab-triage setup")
        );
        let one = [inst(Some("work"), "aaa")];
        assert_eq!(select(&one, None).unwrap().info.instance_id, "aaa");
        let two = [inst(Some("work"), "aaa"), inst(Some("home"), "bbb")];
        let err = select(&two, None).unwrap_err().to_string();
        assert!(err.contains("work") && err.contains("home"), "{err}");
    }

    #[test]
    fn selection_with_flag() {
        let all = [
            inst(Some("work"), "a1b2"),
            inst(Some("work-2"), "c3d4"),
            inst(None, "e5f6"),
        ];
        // Exact name beats being a prefix of another name.
        assert_eq!(select(&all, Some("work")).unwrap().info.instance_id, "a1b2");
        assert_eq!(
            select(&all, Some("work-")).unwrap().info.instance_id,
            "c3d4"
        );
        assert_eq!(select(&all, Some("e5")).unwrap().info.instance_id, "e5f6");
        assert!(
            select(&all, Some("zzz"))
                .unwrap_err()
                .to_string()
                .contains("no instance matches")
        );
        assert!(
            select(&all, Some("wo"))
                .unwrap_err()
                .to_string()
                .contains("matches several")
        );
        assert!(
            select(&[], Some("work"))
                .unwrap_err()
                .to_string()
                .contains("tab-triage setup")
        );
        let dup = [inst(Some("x"), "1"), inst(Some("x"), "2")];
        assert!(
            select(&dup, Some("x"))
                .unwrap_err()
                .to_string()
                .contains("several instances are named")
        );
    }

    #[test]
    fn instance_key_falls_back_to_id() {
        assert_eq!(inst(Some("work"), "id").info.key().as_deref(), Some("work"));
        assert_eq!(inst(None, "id").info.key(), None);
        assert_eq!(inst(Some("../x"), "id").info.key(), None);
        assert_eq!(inst(Some(".."), "id").info.key(), None);
    }
}
