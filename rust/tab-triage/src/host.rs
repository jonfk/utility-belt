//! Native messaging host: relays socket requests to the extension.
//!
//! stdout carries native messaging frames only; diagnostics go to stderr.

use std::collections::HashMap;
use std::ffi::CString;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::client;
use crate::framing::{read_frame, write_frame};
use crate::paths::{Paths, VERSION};
use crate::profile::{self, Detection};

macro_rules! log {
    ($($arg:tt)*) => { eprintln!("tab-triage host: {}", format!($($arg)*)) };
}

#[derive(Debug, Clone, Default)]
struct Hello {
    instance_id: Option<String>,
    name: Option<String>,
    extension_version: Option<String>,
}

struct Shared {
    stdout: Mutex<io::Stdout>,
    pending: Mutex<HashMap<u64, Sender<Value>>>,
    next_id: AtomicU64,
    connected: AtomicBool,
    hello: Mutex<Option<Hello>>,
    detection: Mutex<Detection>,
    active_connections: AtomicUsize,
    /// This host's own socket, skipped when asking the other hosts.
    socket: PathBuf,
}

/// How long a peer host gets to answer `whoami` while a welcome is prepared.
const PEER_TIMEOUT: Duration = Duration::from_millis(500);

static SOCKET_PATH: OnceLock<CString> = OnceLock::new();

extern "C" fn on_signal(sig: libc::c_int) {
    if let Some(p) = SOCKET_PATH.get() {
        // SAFETY: unlink and _exit are async-signal-safe.
        unsafe { libc::unlink(p.as_ptr()) };
    }
    unsafe { libc::_exit(128 + sig) };
}

pub fn run() -> Result<()> {
    let paths = Paths::from_env()?;
    let run_dir = paths.run_dir();
    std::fs::create_dir_all(&run_dir).with_context(|| format!("creating {}", run_dir.display()))?;
    std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700))?;
    let sock_path = run_dir.join(format!("{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)
        .with_context(|| format!("binding {}", sock_path.display()))?;
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;
    if let Ok(c) = CString::new(sock_path.as_os_str().as_bytes()) {
        let _ = SOCKET_PATH.set(c);
        let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: installing a handler that only calls async-signal-safe functions.
        unsafe {
            libc::signal(libc::SIGTERM, handler);
            libc::signal(libc::SIGINT, handler);
            libc::signal(libc::SIGHUP, handler);
        }
    }
    log!("listening on {}", sock_path.display());

    let shared = Arc::new(Shared {
        stdout: Mutex::new(io::stdout()),
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        connected: AtomicBool::new(true),
        hello: Mutex::new(None),
        detection: Mutex::new(Detection::default()),
        active_connections: AtomicUsize::new(0),
        socket: sock_path.clone(),
    });

    {
        let shared = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let shared = shared.clone();
                        shared.active_connections.fetch_add(1, Ordering::SeqCst);
                        std::thread::spawn(move || {
                            if let Err(e) = handle_connection(&shared, stream) {
                                log!("connection: {e:#}");
                            }
                            shared.active_connections.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    Err(e) => log!("accept: {e}"),
                }
            }
        });
    }

    let result = read_extension(&shared, &paths);
    shutdown(&shared, &sock_path);
    result
}

/// Read frames from the extension until stdin closes.
fn read_extension(shared: &Arc<Shared>, paths: &Paths) -> Result<()> {
    let mut stdin = io::stdin().lock();
    loop {
        let frame = match read_frame(&mut stdin) {
            Ok(Some(f)) => f,
            Ok(None) => {
                log!("extension disconnected (stdin closed)");
                return Ok(());
            }
            Err(e) => return Err(e).context("reading from the extension"),
        };
        let msg: Value = match serde_json::from_slice(&frame) {
            Ok(v) => v,
            Err(e) => {
                log!("ignoring malformed message from extension: {e}");
                continue;
            }
        };
        if let Some(event) = msg.get("event").and_then(Value::as_str) {
            handle_event(shared, paths, event, &msg);
        } else if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            let waiter = shared.pending.lock().unwrap().remove(&id);
            match waiter {
                Some(tx) => {
                    let _ = tx.send(msg);
                }
                None => log!("response for unknown id {id}"),
            }
        } else {
            log!("ignoring message without event or id");
        }
    }
}

fn handle_event(shared: &Arc<Shared>, paths: &Paths, event: &str, msg: &Value) {
    let str_field = |k: &str| msg.get(k).and_then(Value::as_str).map(str::to_string);
    match event {
        "hello" => {
            let hello = Hello {
                instance_id: str_field("instanceId"),
                name: str_field("name"),
                extension_version: str_field("extensionVersion"),
            };
            let email = str_field("email");
            let detection = profile::detect(&paths.home, email.as_deref());
            let disk_version = disk_version(&paths.extension_dir());
            let suggested = suggest_name(paths, &shared.socket, &detection, &hello);
            let welcome = welcome(
                &detection,
                &hello,
                disk_version.as_deref(),
                suggested.as_deref(),
            );
            log!(
                "hello from instance {:?} (extension {:?}); browser {:?}, profile {:?}",
                hello.instance_id,
                hello.extension_version,
                detection.browser,
                detection.profile_name
            );
            let undetected = detection.profile_name.is_none();
            *shared.detection.lock().unwrap() = detection;
            *shared.hello.lock().unwrap() = Some(hello.clone());
            if let Err(e) = send_to_extension(shared, &welcome) {
                log!("sending welcome: {e}");
            }
            if undetected {
                retry_detection(shared.clone(), paths.clone(), email, hello, disk_version);
            }
        }
        "renamed" => {
            if let Some(h) = shared.hello.lock().unwrap().as_mut() {
                h.name = str_field("name");
            }
        }
        other => log!("ignoring unknown event {other:?}"),
    }
}

/// Right after the extension is first loaded, the browser has not yet written
/// the files profile detection reads. Look again a few times and, on success,
/// send a second `welcome` so the extension can name itself.
fn retry_detection(
    shared: Arc<Shared>,
    paths: Paths,
    email: Option<String>,
    hello: Hello,
    disk_version: Option<String>,
) {
    std::thread::spawn(move || {
        for delay in [2, 3, 5, 5, 10, 15, 30] {
            std::thread::sleep(Duration::from_secs(delay));
            if !shared.connected.load(Ordering::SeqCst) {
                return;
            }
            let detection = profile::detect(&paths.home, email.as_deref());
            if detection.profile_name.is_none() {
                continue;
            }
            log!("profile detected on retry: {:?}", detection.profile_name);
            let suggested = suggest_name(&paths, &shared.socket, &detection, &hello);
            let welcome = welcome(
                &detection,
                &hello,
                disk_version.as_deref(),
                suggested.as_deref(),
            );
            *shared.detection.lock().unwrap() = detection;
            if let Err(e) = send_to_extension(&shared, &welcome) {
                log!("sending welcome: {e}");
            }
            return;
        }
    });
}

/// `suggestedName`: the profile name's slug, unique among the other instances
/// connected right now (asked through their hosts' sockets).
fn suggest_name(paths: &Paths, own_socket: &Path, d: &Detection, hello: &Hello) -> Option<String> {
    d.profile_name.as_ref()?;
    let taken: Vec<String> = client::discover_except(paths, Some(own_socket), Some(PEER_TIMEOUT))
        .into_iter()
        .filter(|i| hello.instance_id.as_deref() != Some(i.info.instance_id.as_str()))
        .filter_map(|i| i.info.name)
        .collect();
    profile::suggest_name(d.profile_name.as_deref(), d.browser.as_deref(), &taken)
}

fn welcome(
    d: &Detection,
    hello: &Hello,
    disk_version: Option<&str>,
    suggested_name: Option<&str>,
) -> Value {
    let reload = disk_version.is_some_and(|v| Some(v) != hello.extension_version.as_deref());
    json!({
        "event": "welcome",
        "hostVersion": VERSION,
        "browser": d.browser,
        "profileName": d.profile_name,
        "profileCandidates": d.profile_candidates,
        "suggestedName": suggested_name,
        "reload": reload,
        "diskVersion": disk_version,
    })
}

fn disk_version(extension_dir: &Path) -> Option<String> {
    let text = std::fs::read(extension_dir.join("manifest.json")).ok()?;
    let v: Value = serde_json::from_slice(&text).ok()?;
    v.get("version")?.as_str().map(str::to_string)
}

fn send_to_extension(shared: &Shared, msg: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(msg).map_err(io::Error::other)?;
    let mut out = shared.stdout.lock().unwrap();
    write_frame(&mut *out, &bytes)
}

fn error_response(id: &Value, code: &str, message: &str) -> Value {
    json!({"id": id, "error": {"code": code, "message": message}})
}

fn handle_connection(shared: &Shared, stream: UnixStream) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let response = respond(shared, &line);
    let mut out = stream;
    let mut text = serde_json::to_string(&response)?;
    text.push('\n');
    out.write_all(text.as_bytes())?;
    out.flush()?;
    Ok(())
}

fn respond(shared: &Shared, line: &str) -> Value {
    let req: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(e) => {
            return error_response(
                &Value::Null,
                "invalid_params",
                &format!("request is not JSON: {e}"),
            );
        }
    };
    let client_id = req.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return error_response(&client_id, "invalid_params", "request has no method");
    };
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    if method == "whoami" {
        return match whoami(shared) {
            Some(result) => json!({"id": client_id, "result": result}),
            None => error_response(
                &client_id,
                "extension_disconnected",
                "the extension has not said hello yet",
            ),
        };
    }
    if !shared.connected.load(Ordering::SeqCst) {
        return error_response(
            &client_id,
            "extension_disconnected",
            "the extension is not connected",
        );
    }

    let native_id = shared.next_id.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = channel();
    shared.pending.lock().unwrap().insert(native_id, tx);
    let msg = json!({"id": native_id, "method": method, "params": params});
    if let Err(e) = send_to_extension(shared, &msg) {
        shared.pending.lock().unwrap().remove(&native_id);
        let code = if e.kind() == io::ErrorKind::InvalidInput {
            "invalid_params"
        } else {
            "extension_disconnected"
        };
        return error_response(&client_id, code, &e.to_string());
    }
    match rx.recv() {
        Ok(mut reply) => {
            if let Some(obj) = reply.as_object_mut() {
                obj.insert("id".into(), client_id);
            }
            reply
        }
        Err(_) => error_response(
            &client_id,
            "extension_disconnected",
            "the extension disconnected before answering",
        ),
    }
}

fn whoami(shared: &Shared) -> Option<Value> {
    let hello = shared.hello.lock().unwrap().clone()?;
    let d = shared.detection.lock().unwrap().clone();
    Some(json!({
        "instanceId": hello.instance_id,
        "name": hello.name,
        "browser": d.browser,
        "profileName": d.profile_name,
        "extensionVersion": hello.extension_version,
        "hostVersion": VERSION,
        "pid": std::process::id(),
    }))
}

/// Stop accepting, fail outstanding requests, and give their connection
/// threads a moment to write the error back.
fn shutdown(shared: &Shared, sock_path: &PathBuf) {
    let _ = std::fs::remove_file(sock_path);
    shared.connected.store(false, Ordering::SeqCst);
    shared.pending.lock().unwrap().clear();
    let deadline = Instant::now() + Duration::from_secs(1);
    while shared.active_connections.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_reload_logic() {
        let d = Detection {
            browser: Some("Google Chrome".into()),
            user_data_dir: None,
            profile_name: Some("work".into()),
            profile_candidates: vec!["work".into(), "personal".into()],
        };
        let hello = Hello {
            instance_id: Some("abc".into()),
            name: None,
            extension_version: Some("0.1.0".into()),
        };
        let w = welcome(&d, &hello, Some("0.1.0"), Some("work-brave"));
        assert_eq!(w["reload"], false);
        assert_eq!(w["suggestedName"], "work-brave");
        assert_eq!(w["diskVersion"], "0.1.0");
        assert_eq!(w["profileCandidates"], json!(["work", "personal"]));
        assert_eq!(welcome(&d, &hello, Some("0.2.0"), None)["reload"], true);
        let w = welcome(&d, &hello, None, None);
        assert_eq!(w["reload"], false);
        assert_eq!(w["diskVersion"], Value::Null);
        assert_eq!(w["suggestedName"], Value::Null);
    }
}
