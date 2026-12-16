//! CLI side of the daemon socket: requests, starting the daemon, waiting for
//! instances, and picking the instance a command talks to.

use std::fmt;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::paths::Paths;

/// How long after a daemon start every instance may take to connect: a
/// sleeping service worker retries on a 30-second alarm.
pub const SETTLE_MS: u64 = 35_000;
/// How long a freshly spawned daemon gets to open its socket.
const START_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(200);

/// An error response from the daemon or extension.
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

/// The daemon's socket is absent or nobody listens on it.
#[derive(Debug)]
pub struct NotRunning;

impl fmt::Display for NotRunning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the tab-triage daemon is not running")
    }
}

impl std::error::Error for NotRunning {}

/// Send one request line and return its `result`, or the error as `RpcError`.
/// Connection failures meaning "no daemon" come back as `NotRunning`.
pub fn request(sock: &Path, req: &Value) -> Result<Value> {
    let mut stream = match UnixStream::connect(sock) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(NotRunning.into());
        }
        Err(e) => return Err(e).with_context(|| format!("connecting to {}", sock.display())),
    };
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    if reply.trim().is_empty() {
        bail!("the daemon closed the connection without answering");
    }
    let mut v: Value = serde_json::from_str(reply.trim()).context("parsing the daemon's reply")?;
    if let Some(err) = v.get("error") {
        let err: RpcError = serde_json::from_value(err.clone()).unwrap_or(RpcError {
            code: "internal".into(),
            message: err.to_string(),
        });
        return Err(err.into());
    }
    Ok(v.get_mut("result").map(Value::take).unwrap_or(Value::Null))
}

pub fn is_not_running(e: &anyhow::Error) -> bool {
    e.downcast_ref::<NotRunning>().is_some()
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct InstanceInfo {
    pub instance_id: String,
    pub name: Option<String>,
    pub browser: Option<String>,
    pub extension_version: Option<String>,
    pub connected_at: Option<u64>,
}

impl InstanceInfo {
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or("(unnamed)")
    }

    /// Directory name for per-instance context files: the instance name.
    /// None while the instance has no name (or one that is not a safe single
    /// path segment): a folder made under some stand-in key would be orphaned
    /// the moment the instance is named.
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

/// `daemon.status`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Status {
    pub version: String,
    pub pid: u32,
    pub port: u16,
    pub uptime_ms: u64,
    pub idle_exit_ms: u64,
    pub instances: Vec<InstanceInfo>,
}

impl Status {
    /// Whether instances may still be connecting after a daemon start.
    pub fn settling(&self) -> bool {
        self.uptime_ms < SETTLE_MS
    }
}

/// A live daemon.
pub struct Daemon {
    sock: PathBuf,
}

impl Daemon {
    /// The running daemon, without starting one.
    pub fn running(paths: &Paths) -> Result<Option<(Daemon, Status)>> {
        let d = Daemon {
            sock: paths.daemon_socket(),
        };
        match d.status() {
            Ok(s) => Ok(Some((d, s))),
            Err(e) if is_not_running(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The running daemon, starting one if there is none.
    pub fn ensure(paths: &Paths) -> Result<(Daemon, Status)> {
        if let Some(found) = Self::running(paths)? {
            return Ok(found);
        }
        start(paths)?;
        let d = Daemon {
            sock: paths.daemon_socket(),
        };
        let s = d.status()?;
        Ok((d, s))
    }

    pub fn status(&self) -> Result<Status> {
        let v = request(&self.sock, &json!({"id": 1, "method": "daemon.status"}))?;
        serde_json::from_value(v).context("unexpected daemon.status shape")
    }

    /// Ask the daemon to exit and wait until it is gone: its process, or at
    /// least its socket and port (a process that exited but was not yet
    /// reaped by its parent still exists).
    pub fn stop(&self, status: &Status) -> Result<()> {
        request(&self.sock, &json!({"id": 1, "method": "daemon.stop"}))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let gone =
            || !process_alive(status.pid) || (!self.sock.exists() && !port_open(status.port));
        while !gone() {
            if Instant::now() > deadline {
                bail!(
                    "the daemon (pid {}) did not exit within 5 seconds",
                    status.pid
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    /// Relay `method` to `instance` (an instance id).
    pub fn call(&self, instance: &str, method: &str, params: Value) -> Result<Value> {
        request(
            &self.sock,
            &json!({"id": 1, "method": method, "instance": instance, "params": params}),
        )
    }

    /// Poll `daemon.status` until an instance `want` could mean is connected,
    /// or the daemon has been up long enough that every instance had its
    /// chance. When `want` is None the instance is chosen implicitly, so wait
    /// for every instance in `recent` (ids this CLI used lately) as well:
    /// otherwise a command would silently go to whichever profile happened to
    /// connect first. One note on stderr while waiting.
    pub fn wait_for(
        &self,
        mut status: Status,
        want: Option<&str>,
        recent: &[String],
    ) -> Result<Status> {
        let mut noted = false;
        while status.settling() && !wanted_present(&status.instances, want, recent) {
            if !noted {
                eprintln!(
                    "note: waiting for the browser extension to connect to the tab-triage daemon \
                     (it can take up to 30 seconds after the daemon starts)"
                );
                noted = true;
            }
            std::thread::sleep(POLL);
            status = self.status()?;
        }
        Ok(status)
    }
}

/// Whether `instances` has one `want` could select; for None, at least one
/// instance and every instance id in `recent`.
fn wanted_present(instances: &[InstanceInfo], want: Option<&str>, recent: &[String]) -> bool {
    match want {
        None => {
            !instances.is_empty()
                && recent
                    .iter()
                    .all(|id| instances.iter().any(|i| &i.instance_id == id))
        }
        Some(w) => instances.iter().any(|i| {
            i.name.as_deref().is_some_and(|n| n.starts_with(w)) || i.instance_id.starts_with(w)
        }),
    }
}

fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(200),
    )
    .is_ok()
}

fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Start `tab-triage daemon run` detached and wait for its socket.
fn start(paths: &Paths) -> Result<()> {
    let pairing = paths.pairing_file();
    if !pairing.is_file() {
        bail!(
            "no pairing file at {}; run `tab-triage setup` first",
            pairing.display()
        );
    }
    let log_path = paths.daemon_log();
    if let Some(dir) = log_path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("opening {}", log_path.display()))?;
    let log_start = log.metadata().map(|m| m.len()).unwrap_or(0);
    let exe = std::env::current_exe().context("locating the tab-triage executable")?;
    let mut cmd = Command::new(&exe);
    cmd.args(["daemon", "run"])
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // SAFETY: setsid is async-signal-safe; the child only calls it before exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {} daemon run", exe.display()))?;

    let sock = paths.daemon_socket();
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match request(&sock, &json!({"id": 1, "method": "daemon.status"})) {
            Ok(_) => return Ok(()),
            Err(e) if is_not_running(&e) => {}
            Err(e) => return Err(e),
        }
        if let Some(status) = child.try_wait()? {
            // Another CLI may have started a daemon at the same moment; this
            // one then lost the port. Use the winner.
            std::thread::sleep(Duration::from_millis(300));
            if Daemon::running(paths)?.is_some() {
                return Ok(());
            }
            bail!(
                "the daemon exited ({status}) right after starting.\n{}",
                log_tail(&log_path, log_start)
            );
        }
        if Instant::now() > deadline {
            bail!(
                "the daemon did not open {} within {} seconds.\n{}",
                sock.display(),
                START_TIMEOUT.as_secs(),
                log_tail(&log_path, log_start)
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// What the daemon wrote to its log since `from`, for an error message.
fn log_tail(log_path: &Path, from: u64) -> String {
    let mut text = String::new();
    if let Ok(mut f) = fs::File::open(log_path) {
        let _ = f.seek(SeekFrom::Start(from));
        let _ = f.take(16 * 1024).read_to_string(&mut text);
    }
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(20)..].join("\n");
    if tail.trim().is_empty() {
        format!("Nothing was logged; see {}", log_path.display())
    } else {
        format!("From {}:\n{tail}", log_path.display())
    }
}

/// Names that more than one instance has. Such instances are addressed by id
/// prefix only.
pub fn duplicate_names(instances: &[InstanceInfo]) -> Vec<String> {
    let mut names: Vec<&str> = instances.iter().filter_map(|i| i.name.as_deref()).collect();
    names.sort_unstable();
    let mut dups: Vec<String> = names
        .windows(2)
        .filter(|w| w[0] == w[1])
        .map(|w| w[0].to_string())
        .collect();
    dups.dedup();
    dups
}

/// Pick the instance a command should talk to: an exact name, else a unique
/// prefix of a name or id, else the sole instance when `want` is None. A name
/// several instances share does not count; those are picked by id prefix.
pub fn select<'a>(instances: &'a [InstanceInfo], want: Option<&str>) -> Result<&'a InstanceInfo> {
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
    let dups = duplicate_names(instances);
    let unique_name = |i: &'a InstanceInfo| -> Option<&'a str> {
        i.name.as_deref().filter(|n| !dups.iter().any(|d| d == n))
    };
    let exact: Vec<&InstanceInfo> = instances
        .iter()
        .filter(|i| i.name.as_deref() == Some(want))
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
    let prefixed: Vec<&InstanceInfo> = instances
        .iter()
        .filter(|i| {
            unique_name(i).is_some_and(|n| n.starts_with(want)) || i.instance_id.starts_with(want)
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
        "no tab-triage instance is connected to the daemon: the browser must be running with the \
         tab-triage extension loaded (`tab-triage setup` prints the steps)"
    )
}

fn list<'a>(it: impl Iterator<Item = &'a InstanceInfo>) -> String {
    it.map(|i| {
        format!(
            "  {} ({}, id {})",
            i.display_name(),
            i.browser.as_deref().unwrap_or("unknown browser"),
            i.instance_id
        )
    })
    .collect::<Vec<_>>()
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst(name: Option<&str>, id: &str) -> InstanceInfo {
        InstanceInfo {
            instance_id: id.into(),
            name: name.map(Into::into),
            ..Default::default()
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
        assert_eq!(select(&one, None).unwrap().instance_id, "aaa");
        let unnamed = [inst(None, "bbb")];
        assert_eq!(select(&unnamed, None).unwrap().instance_id, "bbb");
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
        assert_eq!(select(&all, Some("work")).unwrap().instance_id, "a1b2");
        assert_eq!(select(&all, Some("work-")).unwrap().instance_id, "c3d4");
        assert_eq!(select(&all, Some("e5")).unwrap().instance_id, "e5f6");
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
    }

    #[test]
    fn duplicate_names_need_an_id_prefix() {
        let dup = [
            inst(Some("x"), "1a"),
            inst(Some("x"), "2b"),
            inst(Some("xy"), "3c"),
        ];
        assert_eq!(duplicate_names(&dup), vec!["x".to_string()]);
        assert!(
            select(&dup, Some("x"))
                .unwrap_err()
                .to_string()
                .contains("several instances are named")
        );
        // A prefix of the shared name only reaches the uniquely named one.
        assert_eq!(select(&dup, Some("xy")).unwrap().instance_id, "3c");
        assert_eq!(
            select(&[dup[0].clone()], Some("x")).unwrap().instance_id,
            "1a"
        );
        assert_eq!(select(&dup, Some("2")).unwrap().instance_id, "2b");
        assert!(duplicate_names(&[inst(None, "1"), inst(None, "2")]).is_empty());
    }

    #[test]
    fn waiting_targets() {
        let all = [inst(Some("work"), "a1"), inst(None, "b2")];
        assert!(wanted_present(&all, None, &[]));
        assert!(!wanted_present(&[], None, &[]));
        assert!(wanted_present(&all, Some("wo"), &[]));
        assert!(wanted_present(&all, Some("b"), &[]));
        assert!(!wanted_present(&all, Some("home"), &[]));
        // Implicit choice waits for the instances used lately; a named one doesn't.
        let recent = ["a1".to_string(), "c3".to_string()];
        assert!(!wanted_present(&all, None, &recent));
        assert!(wanted_present(&all, None, &recent[..1]));
        assert!(wanted_present(&all, Some("wo"), &recent));
        let s = Status {
            uptime_ms: SETTLE_MS - 1,
            ..Default::default()
        };
        assert!(s.settling());
        let s = Status {
            uptime_ms: SETTLE_MS,
            ..Default::default()
        };
        assert!(!s.settling());
    }

    #[test]
    fn instance_key_needs_a_safe_name() {
        assert_eq!(inst(Some("work"), "id").key().as_deref(), Some("work"));
        assert_eq!(inst(None, "id").key(), None);
        assert_eq!(inst(Some("../x"), "id").key(), None);
        assert_eq!(inst(Some(".."), "id").key(), None);
    }

    #[test]
    fn missing_socket_is_not_running() {
        let e = request(
            Path::new("/nonexistent/tab-triage/daemon.sock"),
            &json!({"id": 1, "method": "daemon.status"}),
        )
        .unwrap_err();
        assert!(is_not_running(&e));
    }
}
