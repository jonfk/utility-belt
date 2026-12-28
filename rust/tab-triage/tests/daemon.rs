//! End to end: the real binary as daemon and CLI under a temporary HOME on a
//! free port, with a tungstenite client playing the extension.

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};

const BIN: &str = env!("CARGO_BIN_EXE_tab-triage");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const ORIGIN: &str = "chrome-extension://ihmponcgnbngijahkglpbjdnlcgjiaah";
const SNAPSHOT: &str = include_str!("fixtures/snapshot.json");
const WORK_ID: &str = "4f1c2b9e-0000-4000-8000-000000000001";
const HOME_ID: &str = "9d8e7f60-0000-4000-8000-000000000002";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Environment

/// A short HOME under /tmp so socket paths stay under the unix limit.
struct TempHome(PathBuf);

impl TempHome {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = PathBuf::from(format!("/tmp/ttd-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn socket(&self) -> PathBuf {
        self.0.join(".local/state/tab-triage/run/daemon.sock")
    }

    fn pairing(&self) -> PathBuf {
        self.0
            .join(".local/share/tab-triage/extension/pairing.json")
    }

    /// `setup --port <free port>`; returns (port, secret bytes).
    fn setup(&self) -> (u16, Vec<u8>) {
        let port = free_port();
        run_ok(&self.0, &["setup", "--port", &port.to_string()]);
        (port, self.secret())
    }

    fn secret(&self) -> Vec<u8> {
        let v: Value = serde_json::from_slice(&std::fs::read(self.pairing()).unwrap()).unwrap();
        hex(v["secret"].as_str().unwrap())
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A port no other test of this run uses. Taken from below the ephemeral
/// ranges of macOS and Linux: a port the system hands out (`bind` to 0) can be
/// reused as the source port of another test's outgoing connection before the
/// daemon binds it, which made daemon starts fail now and then.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    loop {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let offset = (std::process::id() as u16).wrapping_mul(31).wrapping_add(n);
        let port = 20000 + offset % 10000;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn cli(home: &Path) -> Command {
    let mut c = Command::new(BIN);
    c.env("HOME", home)
        .env_remove("TAB_TRIAGE_INSTANCE")
        // A daemon a test failed to stop still goes away on its own.
        .env("TAB_TRIAGE_IDLE_SECS", "60");
    c
}

fn wait_output(mut child: Child, what: &str, limit: Duration) -> Output {
    let deadline = Instant::now() + limit;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            panic!(
                "{what} timed out; stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn run(home: &Path, args: &[&str]) -> Output {
    let child = cli(home)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_output(child, &args.join(" "), Duration::from_secs(20))
}

fn run_ok(home: &Path, args: &[&str]) -> String {
    let out = run(home, args);
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Run a command expected to fail; returns its stderr.
fn run_err(home: &Path, args: &[&str]) -> String {
    let out = run(home, args);
    assert!(!out.status.success(), "{args:?} unexpectedly succeeded");
    String::from_utf8(out.stderr).unwrap()
}

fn status(home: &Path) -> Value {
    serde_json::from_str(&run_ok(home, &["--json", "daemon", "status"])).unwrap()
}

fn process_alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Stops the daemon of `home` when dropped, whatever happened: `daemon stop`
/// first, then a kill of the process it knows about.
struct DaemonGuard {
    home: PathBuf,
    child: Option<Child>,
    pid: Option<u32>,
}

impl DaemonGuard {
    /// `daemon run` in the foreground, as a child of the test.
    fn start(home: &TempHome, idle_secs: u64) -> Self {
        let log = std::fs::File::create(home.0.join("daemon.out")).unwrap();
        let child = cli(&home.0)
            .args(["daemon", "run"])
            .env("TAB_TRIAGE_IDLE_SECS", idle_secs.to_string())
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let pid = child.id();
        let guard = Self {
            home: home.0.clone(),
            child: Some(child),
            pid: Some(pid),
        };
        wait_until("the daemon socket", Duration::from_secs(10), || {
            UnixStream::connect(home.socket()).is_ok()
        });
        guard
    }

    /// A daemon some CLI command started: found through its socket.
    fn adopt(home: &TempHome) -> Self {
        Self {
            home: home.0.clone(),
            child: None,
            pid: None,
        }
    }

    fn remember_pid(&mut self) -> u32 {
        let pid = status(&self.home)["pid"].as_u64().unwrap() as u32;
        self.pid = Some(pid);
        pid
    }

    /// Wait for the foreground daemon to exit on its own.
    fn wait_exit(&mut self, limit: Duration) -> std::process::ExitStatus {
        let child = self.child.as_mut().expect("a foreground daemon");
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "the daemon did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if self.pid.is_none()
            && let Ok(out) = cli(&self.home)
                .args(["--json", "daemon", "status"])
                .output()
            && let Ok(v) = serde_json::from_slice::<Value>(&out.stdout)
        {
            self.pid = v["pid"].as_u64().map(|p| p as u32);
        }
        let _ = cli(&self.home)
            .args(["daemon", "stop"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(5);
            while child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        } else if let Some(pid) = self.pid {
            let deadline = Instant::now() + Duration::from_secs(5);
            while process_alive(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if process_alive(pid) {
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            }
        }
    }
}

fn wait_until(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------
// The fake extension

type Ws = WebSocket<TcpStream>;

fn ws_open(port: u16, origin: &str, path: &str) -> Result<Ws, tungstenite::Error> {
    let mut req = format!("ws://127.0.0.1:{port}{path}")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert("Origin", origin.parse().unwrap());
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let (ws, _) = tungstenite::client(req, stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(e) => e,
        tungstenite::HandshakeError::Interrupted(_) => panic!("handshake interrupted"),
    })?;
    Ok(ws)
}

fn hmac_hex(key: &[u8], label: &str, client: &str, server: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
    mac.update(format!("{label}:{client}:{server}").as_bytes());
    to_hex(&mac.finalize().into_bytes())
}

fn send(ws: &mut Ws, v: Value) {
    ws.send(Message::text(v.to_string())).unwrap();
}

/// The next JSON message, skipping pings (answered); None when the daemon
/// closed the socket.
fn recv(ws: &mut Ws) -> Option<Value> {
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["event"] == "ping" {
                    send(ws, json!({"event": "pong"}));
                    continue;
                }
                return Some(v);
            }
            Ok(Message::Close(_)) => continue,
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                panic!("no message from the daemon in time")
            }
            Err(_) => return None,
        }
    }
}

/// Whether the daemon closes the socket within a few seconds.
fn closed_by_daemon(ws: &mut Ws) -> bool {
    ws.get_mut()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    loop {
        match ws.read() {
            Ok(Message::Close(_)) => continue,
            Ok(_) => continue,
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                return true;
            }
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return false;
            }
            Err(_) => return true,
        }
    }
}

/// The handshake; returns the challenge for inspection.
fn authenticate(ws: &mut Ws, key: &[u8]) -> Value {
    let client = "00112233445566778899aabbccddeeff";
    send(ws, json!({"event": "auth.hello", "nonce": client}));
    let challenge = recv(ws).expect("challenge");
    assert_eq!(challenge["event"], "auth.challenge");
    let server = challenge["nonce"].as_str().unwrap().to_string();
    let proof = hmac_hex(key, "tab-triage/extension/v1", client, &server);
    send(ws, json!({"event": "auth.proof", "proof": proof}));
    challenge
}

/// Connect, authenticate and say hello.
fn connect(port: u16, key: &[u8], id: &str, name: Option<&str>) -> Ws {
    let mut ws = ws_open(port, ORIGIN, "/link").expect("websocket upgrade");
    let client = "00112233445566778899aabbccddeeff";
    let challenge = authenticate(&mut ws, key);
    // The daemon proves it holds the secret too.
    let server = challenge["nonce"].as_str().unwrap();
    assert_eq!(
        challenge["proof"],
        hmac_hex(key, "tab-triage/daemon/v1", client, server)
    );
    send(
        &mut ws,
        json!({"event": "hello", "instanceId": id, "name": name,
               "extensionVersion": VERSION, "browser": "Chromium"}),
    );
    let welcome = recv(&mut ws).expect("welcome");
    assert_eq!(welcome["event"], "welcome");
    assert_eq!(welcome["daemonVersion"], VERSION);
    ws
}

enum Act {
    Send(Vec<Value>),
    /// Drop the connection without answering.
    Close,
}

/// Answers relayed requests on its own thread until stopped or closed.
struct Ext {
    stop: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    outbox: Arc<Mutex<Vec<Value>>>,
    inbox: Arc<Mutex<Vec<Value>>>,
    thread: Option<JoinHandle<Vec<String>>>,
}

impl Ext {
    fn spawn(mut ws: Ws, mut handler: impl FnMut(&Value) -> Act + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));
        let outbox: Arc<Mutex<Vec<Value>>> = Arc::default();
        let inbox: Arc<Mutex<Vec<Value>>> = Arc::default();
        ws.get_mut()
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let (s, c, o, i) = (stop.clone(), closed.clone(), outbox.clone(), inbox.clone());
        let thread = std::thread::spawn(move || {
            let mut methods = Vec::new();
            loop {
                for v in o.lock().unwrap().drain(..) {
                    send(&mut ws, v);
                }
                if s.load(Ordering::SeqCst) {
                    let _ = ws.close(None);
                    let _ = ws.flush();
                    break;
                }
                let msg = match ws.read() {
                    Ok(Message::Text(t)) => serde_json::from_str::<Value>(t.as_str()).unwrap(),
                    Ok(_) => continue,
                    Err(tungstenite::Error::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                };
                if msg["event"] == "ping" {
                    send(&mut ws, json!({"event": "pong"}));
                    continue;
                }
                if msg.get("method").is_none() {
                    i.lock().unwrap().push(msg);
                    continue;
                }
                methods.push(msg["method"].as_str().unwrap().to_string());
                match handler(&msg) {
                    Act::Send(out) => {
                        for v in out {
                            send(&mut ws, v);
                        }
                    }
                    Act::Close => {
                        drop(ws);
                        break;
                    }
                }
            }
            c.store(true, Ordering::SeqCst);
            methods
        });
        Self {
            stop,
            closed,
            outbox,
            inbox,
            thread: Some(thread),
        }
    }

    /// Send `v` and wait for the daemon's answer to it.
    fn ask(&self, v: Value) -> Value {
        let id = v["id"].clone();
        self.outbox.lock().unwrap().push(v);
        let mut found = None;
        wait_until("an answer to the extension", Duration::from_secs(5), || {
            let mut inbox = self.inbox.lock().unwrap();
            if let Some(pos) = inbox.iter().position(|m| m["id"] == id) {
                found = Some(inbox.remove(pos));
            }
            found.is_some()
        });
        found.unwrap()
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Close the socket; returns the methods it was asked.
    fn finish(mut self) -> Vec<String> {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take().unwrap().join().unwrap()
    }
}

impl Drop for Ext {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn ok(id: &Value, result: Value) -> Act {
    Act::Send(vec![json!({"id": id, "result": result})])
}

/// The extension most tests want. Two `content` requests are held until both
/// arrived and then answered in reverse order, so each CLI only gets the right
/// text if the daemon routes replies by id. A submit whose `expect` lists tab
/// 103 is refused as `stale`. Every `batch.submit`'s params go to `submits`.
fn standard(submits: Arc<Mutex<Vec<Value>>>) -> impl FnMut(&Value) -> Act + Send + 'static {
    let mut held: Vec<(Value, i64)> = Vec::new();
    let mut batch_counter = 0;
    move |msg| {
        let id = &msg["id"];
        let params = &msg["params"];
        match msg["method"].as_str().unwrap() {
            "snapshot" => ok(id, serde_json::from_str(SNAPSHOT).unwrap()),
            "batch.submit" => {
                submits.lock().unwrap().push(params.clone());
                if !params["expect"]["urls"]["103"].is_null() {
                    return Act::Send(vec![json!({"id": id, "error": {"code": "stale", "message":
                        "1 tab changed since the snapshot:\n  tab 103: expected https://example.com/a, now https://example.com/b"}})]);
                }
                let mode = params["mode"].as_str().unwrap();
                let batches: Vec<Value> = params["batches"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|b| {
                        batch_counter += 1;
                        let items: Vec<Value> = b["tabs"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|t| json!({"tabId": t, "url": "https://x", "title": "x", "selected": true, "outcome": null, "error": null}))
                            .collect();
                        json!({
                            "id": format!("b{batch_counter}"), "sessionId": "s1", "mode": mode,
                            "status": if mode == "apply" { "applied" } else { "pending" },
                            "rationale": b["rationale"], "action": b["action"],
                            "originalAction": null, "items": items, "note": null,
                            "resolvedBy": if mode == "apply" { json!("agent") } else { Value::Null },
                            "createdAt": 0, "resolvedAt": null, "undoneAt": null, "undoable": true
                        })
                    })
                    .collect();
                ok(id, json!(batches))
            }
            "content" => {
                held.push((id.clone(), params["tabId"].as_i64().unwrap()));
                if held.len() < 2 {
                    return Act::Send(vec![]);
                }
                Act::Send(
                    held.drain(..)
                        .rev()
                        .map(|(id, tab)| {
                            json!({"id": id, "result": {
                                "tabId": tab, "url": format!("https://tab/{tab}"), "title": format!("Tab {tab}"),
                                "text": format!("text of tab {tab}"), "totalChars": 13,
                                "truncated": false, "loaded": false
                            }})
                        })
                        .collect(),
                )
            }
            "instance.rename" => {
                let name = params["name"].clone();
                Act::Send(vec![
                    json!({"event": "renamed", "name": name}),
                    json!({"id": id, "result": {"name": name}}),
                ])
            }
            "wait" => ok(id, json!({"reason": "all_resolved", "session": null})),
            other => Act::Send(vec![
                json!({"id": id, "error": {"code": "unknown_method", "message": other}}),
            ]),
        }
    }
}

fn spawn_cli(home: &Path, args: &[&str]) -> Child {
    cli(home)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

// ---------------------------------------------------------------------------
// Tests

#[test]
fn cli_commands_relay_through_the_daemon() {
    let home = TempHome::new();
    let (port, key) = home.setup();
    let _daemon = DaemonGuard::start(&home, 60);
    let config = home.0.join(".config/tab-triage");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("AGENTS.md"), "Never close pinned tabs.\n").unwrap();

    let submits: Arc<Mutex<Vec<Value>>> = Arc::default();
    let ext = Ext::spawn(
        connect(port, &key, WORK_ID, Some("work")),
        standard(submits.clone()),
    );

    // instances
    let out = run_ok(&home.0, &["instances"]);
    let first = out.lines().next().unwrap();
    assert_eq!(
        first,
        format!("work | Chromium | extension {VERSION} | id {WORK_ID}"),
        "{out}"
    );
    assert!(!out.contains("warning"), "{out}");
    assert!(
        out.contains("other browser profiles may still be connecting"),
        "{out}"
    );
    let v: Value = serde_json::from_str(&run_ok(&home.0, &["--json", "instances"])).unwrap();
    assert_eq!(v[0]["instanceId"], WORK_ID);
    assert_eq!(v[0]["browser"], "Chromium");
    assert!(v[0]["connectedAt"].as_u64().unwrap() > 0);

    // snapshot (text and JSON)
    let out = run_ok(&home.0, &["snapshot"]);
    assert!(
        out.starts_with("# tab-triage snapshot: instance work (Chromium), "),
        "{out}"
    );
    assert!(
        out.contains("## Preferences: ~/.config/tab-triage/AGENTS.md\nNever close pinned tabs.\n"),
        "{out}"
    );
    assert!(
        out.contains("## Agent memory: ~/.config/tab-triage/work/MEMORY.md\n(no file)\n"),
        "{out}"
    );
    assert!(out.contains("    101 | Terraform docs | "), "{out}");
    assert!(config.join("work").is_dir());
    let snapshots = home.0.join(".local/state/tab-triage/snapshots");
    let cached: Value =
        serde_json::from_slice(&std::fs::read(snapshots.join(format!("{WORK_ID}.json"))).unwrap())
            .unwrap();
    assert_eq!(cached["browserRun"], "run-1");
    let v: Value =
        serde_json::from_str(&run_ok(&home.0, &["-i", "wo", "--json", "snapshot"])).unwrap();
    assert_eq!(
        v["context"]["global"]["content"],
        "Never close pinned tabs.\n"
    );
    assert_eq!(v["snapshot"]["tabs"].as_array().unwrap().len(), 5);

    // propose / apply
    assert_eq!(
        run_ok(
            &home.0,
            &["propose", "close", "--why", "old tabs", "101", "102"]
        ),
        "b1 pending close: 2 tabs\n"
    );
    let mut child = cli(&home.0)
        .args(["apply", "--file", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"[{"rationale": "r", "action": {"type": "group", "title": "T", "color": "blue"}, "tabs": [101]},
                        {"rationale": "r", "action": {"type": "update_group", "groupId": 12, "collapsed": true}}]"#)
        .unwrap();
    let out = wait_output(child, "apply --file", Duration::from_secs(20));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "b2 applied group as \"T\" blue: 1 tab\nb3 applied update_group 12 collapsed=true\n"
    );

    // A tab that changed since the snapshot: the extension's message, then a hint.
    let err = run_err(&home.0, &["propose", "close", "--why", "r", "103"]);
    assert!(
        err.ends_with(
            "tab 103: expected https://example.com/a, now https://example.com/b\n\
             take a new snapshot (tab-triage snapshot) and decide again, or pass --force to act anyway\n"
        ),
        "{err}"
    );
    assert_eq!(
        run_ok(
            &home.0,
            &["propose", "--force", "close", "--why", "r", "103"]
        ),
        "b4 pending close: 1 tab\n"
    );

    // Unknown methods come back as errors with a non-zero exit.
    assert!(run_err(&home.0, &["review"]).contains("unknown_method"));

    // Concurrent requests answered out of order reach the right client.
    let a = spawn_cli(&home.0, &["content", "1"]);
    let b = spawn_cli(&home.0, &["content", "2"]);
    let out_a = wait_output(a, "content 1", Duration::from_secs(20));
    let out_b = wait_output(b, "content 2", Duration::from_secs(20));
    assert!(out_a.status.success() && out_b.status.success());
    assert_eq!(
        String::from_utf8(out_a.stdout).unwrap(),
        "tab 1 | Tab 1\nhttps://tab/1\nchars 13/13\ntext of tab 1\n"
    );
    assert!(
        String::from_utf8(out_b.stdout)
            .unwrap()
            .ends_with("text of tab 2\n")
    );

    // rename goes through, and the renamed event updates the listing.
    assert_eq!(run_ok(&home.0, &["rename", "home"]), "renamed to home\n");
    assert!(run_ok(&home.0, &["instances"]).starts_with("home | "));

    // paths names the daemon's files and, for a named instance, its own.
    let out = run_ok(&home.0, &["paths"]);
    assert!(
        out.contains(&format!("daemon socket: {}", home.socket().display())),
        "{out}"
    );
    assert!(out.contains("pairing file: "), "{out}");
    assert!(out.contains("tab-triage/home/MEMORY.md"), "{out}");

    let methods = ext.finish();
    assert!(
        !methods.iter().any(|m| m.starts_with("daemon.")),
        "{methods:?}"
    );
    // After a snapshot, submits carry what it showed for exactly the named tabs.
    let submits = submits.lock().unwrap();
    assert_eq!(
        submits[0]["expect"],
        json!({"browserRun": "run-1", "urls": {
            "101": "https://developer.hashicorp.com/terraform",
            "102": "https://example.com/a#x"}})
    );
    assert_eq!(submits[3]["expect"], Value::Null, "--force sends no expect");

    // The instance is gone once its socket closes.
    wait_until("the instance to leave", Duration::from_secs(5), || {
        status(&home.0)["instances"].as_array().unwrap().is_empty()
    });
}

#[test]
fn handshake_is_enforced() {
    let home = TempHome::new();
    let (port, key) = home.setup();
    let _daemon = DaemonGuard::start(&home, 60);

    // Wrong origin or path: refused during the upgrade.
    for (origin, path) in [
        ("https://example.com", "/link"),
        (
            "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "/link",
        ),
        (ORIGIN, "/other"),
    ] {
        match ws_open(port, origin, path) {
            Err(tungstenite::Error::Http(resp)) => assert_eq!(resp.status(), 403),
            Err(e) => panic!("{origin} {path}: unexpected error {e}"),
            Ok(_) => panic!("{origin} {path}: upgrade accepted"),
        }
    }

    // A message before the handshake closes the socket.
    let mut ws = ws_open(port, ORIGIN, "/link").unwrap();
    send(
        &mut ws,
        json!({"event": "hello", "instanceId": "sneaky", "name": "x", "extensionVersion": VERSION, "browser": null}),
    );
    assert!(closed_by_daemon(&mut ws));

    // A wrong secret: the daemon's proof does not check out for the client,
    // and the client's proof closes the socket. It is never listed.
    let wrong = vec![0x55; 32];
    let mut ws = ws_open(port, ORIGIN, "/link").unwrap();
    let challenge = authenticate(&mut ws, &wrong);
    let server = challenge["nonce"].as_str().unwrap();
    assert_ne!(
        challenge["proof"],
        hmac_hex(
            &wrong,
            "tab-triage/daemon/v1",
            "00112233445566778899aabbccddeeff",
            server
        )
    );
    let _ = ws.send(Message::text(
        json!({"event": "hello", "instanceId": "intruder", "name": "x", "extensionVersion": VERSION, "browser": null}).to_string(),
    ));
    assert!(closed_by_daemon(&mut ws));
    assert_eq!(status(&home.0)["instances"], json!([]));

    // The right secret is listed.
    let ext = Ext::spawn(connect(port, &key, WORK_ID, None), standard(Arc::default()));
    let s = status(&home.0);
    assert_eq!(s["instances"].as_array().unwrap().len(), 1);
    assert_eq!(s["instances"][0]["instanceId"], WORK_ID);
    assert_eq!(s["instances"][0]["name"], Value::Null);
    assert_eq!(s["port"], port);
    assert_eq!(s["version"], VERSION);
    assert_eq!(s["idleExitMs"], 60_000);
    // An unnamed instance has no per-instance files, and says how to get them.
    let err = String::from_utf8(run(&home.0, &["paths"]).stderr).unwrap();
    assert!(err.contains("Name this profile"), "{err}");
    drop(ext);
}

#[test]
fn instance_names_stay_unique() {
    let home = TempHome::new();
    let (port, key) = home.setup();
    let _daemon = DaemonGuard::start(&home, 60);
    let work = Ext::spawn(
        connect(port, &key, WORK_ID, Some("work")),
        standard(Arc::default()),
    );
    let other = Ext::spawn(
        connect(port, &key, HOME_ID, Some("home")),
        standard(Arc::default()),
    );

    // The CLI cannot rename onto another instance's name (after slugging).
    let err = run_err(&home.0, &["-i", "home", "rename", "Work"]);
    assert!(err.contains("invalid_params"), "{err}");
    assert!(err.contains("already named work"), "{err}");

    // name.check from the review page's side.
    let v = other.ask(json!({"id": "x1", "method": "name.check", "params": {"name": "Work"}}));
    assert_eq!(
        v,
        json!({"id": "x1", "result": {"name": "work", "available": false}})
    );
    let v = other.ask(json!({"id": "x2", "method": "name.check", "params": {"name": "home"}}));
    assert_eq!(v["result"]["available"], true);
    let v = work.ask(json!({"id": "x3", "method": "name.check", "params": {"name": "Spare Room"}}));
    assert_eq!(
        v["result"],
        json!({"name": "spare-room", "available": true})
    );

    assert_eq!(
        run_ok(&home.0, &["-i", "home", "rename", "spare"]),
        "renamed to spare\n"
    );
    assert_eq!(work.finish(), Vec::<String>::new());
    assert_eq!(other.finish(), vec!["instance.rename".to_string()]);

    // Names given while apart can collide: listed with a warning, and only
    // reachable by id prefix.
    let a = Ext::spawn(
        connect(port, &key, WORK_ID, Some("dup")),
        standard(Arc::default()),
    );
    let b = Ext::spawn(
        connect(port, &key, HOME_ID, Some("dup")),
        standard(Arc::default()),
    );
    let out = run_ok(&home.0, &["instances"]);
    assert!(
        out.contains("another connected instance is also named dup, so this one is addressed by id only (`-i 4f1c2b9e`)"),
        "{out}"
    );
    assert!(out.contains("`-i 9d8e7f60`"), "{out}");
    let err = run_err(&home.0, &["-i", "dup", "snapshot"]);
    assert!(err.contains("several instances are named \"dup\""), "{err}");
    assert!(
        run_ok(&home.0, &["-i", "9d8", "snapshot"])
            .starts_with("# tab-triage snapshot: instance dup")
    );
    drop((a, b));
}

#[test]
fn preferences_are_read_and_written_through_the_daemon() {
    let home = TempHome::new();
    let (port, key) = home.setup();
    let _daemon = DaemonGuard::start(&home, 60);
    let work = Ext::spawn(
        connect(port, &key, WORK_ID, Some("work")),
        standard(Arc::default()),
    );
    let dir = home.0.join(".config/tab-triage/work");
    let shown = "~/.config/tab-triage/work/AGENTS.md";

    // No file yet: content is null, and nothing is created by reading.
    let v = work.ask(json!({"id": "x1", "method": "prefs.get", "params": {}}));
    assert_eq!(
        v,
        json!({"id": "x1", "result": {"path": shown, "content": null}})
    );
    assert!(!dir.exists());

    // set creates the directory and writes the file; get reads it back.
    let text = "Keep JIRA tabs.\nNever close the dashboards.\n";
    let v = work.ask(json!({"id": "x2", "method": "prefs.set", "params": {"content": text}}));
    assert_eq!(v, json!({"id": "x2", "result": {"path": shown}}));
    assert_eq!(
        std::fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
        text
    );
    let v = work.ask(json!({"id": "x3", "method": "prefs.get", "params": {}}));
    assert_eq!(v["result"]["content"], text);
    // Only the file itself is left: the temporary file was renamed into place.
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["AGENTS.md"]);

    // The CLI's snapshot shows the same file.
    let out = run_ok(&home.0, &["snapshot"]);
    assert!(
        out.contains(&format!("## Instance preferences: {shown}\n{text}")),
        "{out}"
    );

    // Too large, or no content: refused, and the file is untouched.
    let big = "x".repeat(65537);
    let v = work.ask(json!({"id": "x4", "method": "prefs.set", "params": {"content": big}}));
    assert_eq!(v["error"]["code"], "invalid_params", "{v}");
    let v = work.ask(json!({"id": "x5", "method": "prefs.set", "params": {}}));
    assert_eq!(v["error"]["code"], "invalid_params", "{v}");
    assert_eq!(
        std::fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
        text
    );
    let v = work
        .ask(json!({"id": "x6", "method": "prefs.set", "params": {"content": "x".repeat(65536)}}));
    assert_eq!(v["result"]["path"], shown, "{v}");

    // An unnamed instance has no preferences file.
    let unnamed = Ext::spawn(connect(port, &key, HOME_ID, None), standard(Arc::default()));
    for (n, method) in ["prefs.get", "prefs.set"].into_iter().enumerate() {
        let v = unnamed
            .ask(json!({"id": format!("y{n}"), "method": method, "params": {"content": "x"}}));
        assert_eq!(v["error"]["code"], "invalid_params", "{v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("name the profile"),
            "{v}"
        );
    }
    let names: Vec<String> = std::fs::read_dir(home.0.join(".config/tab-triage"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["work"]);

    // None of these were relayed to the extension as requests.
    assert_eq!(work.finish(), vec!["snapshot".to_string()]);
    assert_eq!(unnamed.finish(), Vec::<String>::new());
}

#[test]
fn reconnects_replace_and_disconnects_fail_requests() {
    let home = TempHome::new();
    let (port, key) = home.setup();
    let _daemon = DaemonGuard::start(&home, 60);

    let first = Ext::spawn(
        connect(port, &key, WORK_ID, Some("work")),
        standard(Arc::default()),
    );
    // The same instance id again: the daemon closes the first connection.
    let second = Ext::spawn(connect(port, &key, WORK_ID, Some("work")), |msg| {
        match msg["method"].as_str().unwrap() {
            "snapshot" => ok(&msg["id"], serde_json::from_str(SNAPSHOT).unwrap()),
            // Goes away in the middle of a held request.
            _ => Act::Close,
        }
    });
    wait_until(
        "the first connection to close",
        Duration::from_secs(5),
        || first.is_closed(),
    );
    assert_eq!(status(&home.0)["instances"].as_array().unwrap().len(), 1);
    assert!(run_ok(&home.0, &["snapshot"]).starts_with("# tab-triage snapshot: instance work"));
    assert_eq!(first.finish(), Vec::<String>::new());

    let err = run_err(&home.0, &["wait", "--timeout", "60"]);
    assert!(err.contains("extension_disconnected"), "{err}");
    assert!(err.contains("went away before answering"), "{err}");
    assert_eq!(second.finish(), vec!["snapshot", "wait"]);
    wait_until("the instance to leave", Duration::from_secs(5), || {
        status(&home.0)["instances"].as_array().unwrap().is_empty()
    });
}

#[test]
fn the_cli_starts_the_daemon_and_waits_for_the_extension() {
    let home = TempHome::new();
    let (port, key) = home.setup();
    assert!(!home.socket().exists());
    let mut daemon = DaemonGuard::adopt(&home);

    let child = spawn_cli(&home.0, &["instances"]);
    // The extension shows up a second after the daemon starts listening.
    wait_until("the daemon port", Duration::from_secs(10), || {
        TcpStream::connect(("127.0.0.1", port)).is_ok()
    });
    std::thread::sleep(Duration::from_secs(1));
    let ext = Ext::spawn(
        connect(port, &key, WORK_ID, Some("work")),
        standard(Arc::default()),
    );
    let out = wait_output(child, "instances", Duration::from_secs(30));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert!(stdout.starts_with("work | Chromium | "), "{stdout}");
    assert!(
        stderr.contains("waiting for the browser extension to connect"),
        "{stderr}"
    );
    assert_eq!(stderr.matches("waiting for").count(), 1, "{stderr}");
    assert!(!stdout.contains("waiting for"), "{stdout}");

    let pid = daemon.remember_pid();
    assert!(process_alive(pid));
    let log = std::fs::read_to_string(home.0.join(".local/state/tab-triage/daemon.log")).unwrap();
    assert!(log.contains("started"), "{log}");
    drop(ext);

    // daemon stop removes the socket and ends the process.
    assert_eq!(
        run_ok(&home.0, &["daemon", "stop"]),
        format!("stopped the daemon (pid {pid})\n")
    );
    assert!(!home.socket().exists());
    assert!(!process_alive(pid));
    assert_eq!(
        run_ok(&home.0, &["daemon", "stop"]),
        "the daemon is not running\n"
    );
    assert_eq!(
        run_ok(&home.0, &["daemon", "status"]),
        "the daemon is not running\n"
    );
}

#[test]
fn a_daemon_that_cannot_start_says_why() {
    let home = TempHome::new();
    let (port, _) = home.setup();
    let _daemon = DaemonGuard::adopt(&home);
    let _taken = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let err = run_err(&home.0, &["snapshot"]);
    assert!(err.contains("already in use"), "{err}");
    assert!(err.contains("tab-triage setup --port"), "{err}");
    assert!(!home.socket().exists());

    // Without setup there is nothing to start.
    let bare = TempHome::new();
    let err = run_err(&bare.0, &["snapshot"]);
    assert!(err.contains("run `tab-triage setup` first"), "{err}");
}

#[test]
fn the_daemon_exits_when_idle() {
    let home = TempHome::new();
    let (port, key) = home.setup();
    let mut daemon = DaemonGuard::start(&home, 2);
    // A request in flight counts as activity: this one is held for longer
    // than the idle period.
    let ext = Ext::spawn(connect(port, &key, WORK_ID, None), |msg| {
        std::thread::sleep(Duration::from_secs(4));
        ok(&msg["id"], json!({"reason": "timeout", "session": null}))
    });
    let started = Instant::now();
    let out = run_ok(&home.0, &["--json", "wait"]);
    assert!(started.elapsed() >= Duration::from_secs(4));
    assert!(out.contains("\"timeout\""), "{out}");
    let status = daemon.wait_exit(Duration::from_secs(10));
    assert!(status.success(), "{status}");
    assert!(started.elapsed() >= Duration::from_secs(6));
    assert!(!home.socket().exists());
    let log = std::fs::read_to_string(home.0.join("daemon.out")).unwrap();
    assert!(log.contains("idle for 2s; exiting"), "{log}");
    drop(ext);
}

#[test]
fn signals_stop_the_daemon() {
    let home = TempHome::new();
    home.setup();
    let mut daemon = DaemonGuard::start(&home, 60);
    let pid = daemon.child.as_ref().unwrap().id();
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    assert!(daemon.wait_exit(Duration::from_secs(5)).success());
    assert!(!home.socket().exists());
}

#[test]
fn setup_keeps_the_secret_and_removes_legacy_manifests() {
    let home = TempHome::new();
    let legacy_dir = if cfg!(target_os = "macos") {
        home.0
            .join("Library/Application Support/Google/Chrome/NativeMessagingHosts")
    } else {
        home.0.join(".config/google-chrome/NativeMessagingHosts")
    };
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let legacy = legacy_dir.join("ca.jonfk.tab_triage.json");
    std::fs::write(&legacy, "{}").unwrap();

    let (port, key) = home.setup();
    assert!(!legacy.exists());
    let mode = std::fs::metadata(home.pairing())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    // setup stops a running daemon, rewrites the extension, keeps the pairing.
    let mut daemon = DaemonGuard::start(&home, 60);
    std::fs::write(&legacy, "{}").unwrap();
    let out = run_ok(&home.0, &["setup"]);
    assert!(out.contains("stopped the running daemon"), "{out}");
    assert!(
        out.contains(&format!(
            "removed legacy native messaging host manifest {}",
            legacy.display()
        )),
        "{out}"
    );
    assert!(
        out.contains(&format!("(port {port}; kept the existing secret and port)")),
        "{out}"
    );
    assert!(out.contains("Load unpacked"), "{out}");
    assert!(daemon.wait_exit(Duration::from_secs(5)).success());
    assert!(!legacy.exists());
    assert_eq!(home.secret(), key);

    let new_port = free_port();
    let out = run_ok(&home.0, &["setup", "--port", &new_port.to_string()]);
    assert!(out.contains(&format!("port changed from {port}")), "{out}");
    let v: Value = serde_json::from_slice(&std::fs::read(home.pairing()).unwrap()).unwrap();
    assert_eq!(v["port"], new_port);
    assert_eq!(home.secret(), key);

    // uninstall stops the daemon and removes the legacy manifest too.
    let mut daemon = DaemonGuard::start(&home, 60);
    std::fs::write(&legacy, "{}").unwrap();
    let out = run_ok(&home.0, &["uninstall"]);
    assert!(out.contains("stopped the running daemon"), "{out}");
    assert!(
        out.contains("removed legacy native messaging host manifest"),
        "{out}"
    );
    assert!(daemon.wait_exit(Duration::from_secs(5)).success());
    assert!(!legacy.exists());
    assert!(!home.pairing().exists());
    // The state folder (snapshot cache, log, socket) goes too, and the
    // stopping daemon does not write it back.
    assert!(!home.0.join(".local/state/tab-triage").exists());
}
