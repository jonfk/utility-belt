//! End to end: the binary as native host, driven by a fake extension over
//! stdin/stdout, and the same binary as the CLI talking to it over the socket.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_tab-triage");
const ORIGIN: &str = "chrome-extension://ihmponcgnbngijahkglpbjdnlcgjiaah/";
const SNAPSHOT: &str = include_str!("fixtures/snapshot.json");
const INSTANCE_ID: &str = "4f1c2b9e-0000-4000-8000-000000000001";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A short HOME under /tmp so socket paths stay under the unix limit.
struct TempHome(PathBuf);

impl TempHome {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = PathBuf::from(format!("/tmp/tt-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn run_dir(&self) -> PathBuf {
        self.0.join(".local/state/tab-triage/run")
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_frame(w: &mut impl Write, v: &Value) {
    let bytes = serde_json::to_vec(v).unwrap();
    w.write_all(&(bytes.len() as u32).to_ne_bytes()).unwrap();
    w.write_all(&bytes).unwrap();
    w.flush().unwrap();
}

fn read_frame(r: &mut impl Read) -> Option<Value> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let mut buf = vec![0u8; u32::from_ne_bytes(len) as usize];
    r.read_exact(&mut buf).ok()?;
    Some(serde_json::from_slice(&buf).unwrap())
}

fn cli(home: &Path) -> Command {
    let mut c = Command::new(BIN);
    c.env("HOME", home).env_remove("TAB_TRIAGE_INSTANCE");
    c
}

fn wait_output(mut child: Child, what: &str) -> Output {
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("{what} timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn run_ok(home: &Path, args: &[&str]) -> String {
    let child = cli(home)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = wait_output(child, &args.join(" "));
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// The fake extension: answers relayed requests. Two `content` requests are
/// held until both arrived and then answered in reverse order, so each CLI
/// only gets the right text if the host routes replies by id. A submit whose
/// `expect` lists tab 103 is refused as `stale`. Returns the methods seen and
/// the params of every `batch.submit`.
fn fake_extension(
    mut from_host: ChildStdout,
    to_host: Arc<Mutex<Option<ChildStdin>>>,
) -> JoinHandle<(Vec<String>, Vec<Value>)> {
    std::thread::spawn(move || {
        let mut methods = Vec::new();
        let mut submits = Vec::new();
        let mut held: Vec<(Value, i64)> = Vec::new();
        let mut batch_counter = 0;
        let send = |v: Value| {
            if let Some(w) = to_host.lock().unwrap().as_mut() {
                write_frame(w, &v);
            }
        };
        while let Some(msg) = read_frame(&mut from_host) {
            let id = msg["id"].clone();
            let method = msg["method"].as_str().unwrap_or("").to_string();
            let params = &msg["params"];
            methods.push(method.clone());
            match method.as_str() {
                "snapshot" => {
                    let snap: Value = serde_json::from_str(SNAPSHOT).unwrap();
                    send(json!({"id": id, "result": snap}));
                }
                "batch.submit" => {
                    submits.push(params.clone());
                    if !params["expect"]["urls"]["103"].is_null() {
                        send(json!({"id": id, "error": {"code": "stale", "message":
                            "1 tab changed since the snapshot:\n  tab 103: expected https://example.com/a, now https://example.com/b"}}));
                        continue;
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
                    send(json!({"id": id, "result": batches}));
                }
                "content" => {
                    held.push((id, params["tabId"].as_i64().unwrap()));
                    if held.len() == 2 {
                        for (id, tab) in held.drain(..).rev() {
                            send(json!({"id": id, "result": {
                                "tabId": tab, "url": format!("https://tab/{tab}"), "title": format!("Tab {tab}"),
                                "text": format!("text of tab {tab}"), "totalChars": 13,
                                "truncated": false, "loaded": false
                            }}));
                        }
                    }
                }
                "instance.rename" => {
                    let name = params["name"].clone();
                    send(json!({"event": "renamed", "name": name}));
                    send(json!({"id": id, "result": {"name": name}}));
                }
                _ => {
                    send(json!({"id": id, "error": {"code": "unknown_method", "message": method}}))
                }
            }
        }
        (methods, submits)
    })
}

#[test]
fn host_relays_cli_requests() {
    let home = TempHome::new();

    // A stale socket from a dead host: discovery must delete it.
    std::fs::create_dir_all(home.run_dir()).unwrap();
    let stale = home.run_dir().join("1.sock");
    drop(UnixListener::bind(&stale).unwrap());
    assert!(stale.exists());

    let config = home.0.join(".config/tab-triage");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("AGENTS.md"), "Never close pinned tabs.\n").unwrap();

    let mut host = Command::new(BIN)
        .arg(ORIGIN)
        .env("HOME", &home.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = host.stdin.take().unwrap();
    let mut stdout = host.stdout.take().unwrap();

    write_frame(
        &mut stdin,
        &json!({"event": "hello", "instanceId": INSTANCE_ID, "name": "work",
                "extensionVersion": "0.1.0", "email": null, "userAgent": "test"}),
    );
    let welcome = read_frame(&mut stdout).expect("welcome");
    assert_eq!(welcome["event"], "welcome");
    assert_eq!(welcome["hostVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(welcome["reload"], false);
    assert_eq!(welcome["diskVersion"], Value::Null);
    assert!(welcome["profileCandidates"].is_array());
    // No profile detected (the parent is not a browser), so nothing to suggest.
    assert_eq!(welcome["suggestedName"], Value::Null);

    let to_host = Arc::new(Mutex::new(Some(stdin)));
    let ext = fake_extension(stdout, to_host.clone());

    let sock = home.run_dir().join(format!("{}.sock", host.id()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sock.exists() {
        assert!(Instant::now() < deadline, "socket never appeared");
        std::thread::sleep(Duration::from_millis(10));
    }

    // instances
    let out = run_ok(&home.0, &["instances"]);
    let first = out.lines().next().unwrap();
    assert!(first.starts_with("work | "), "{out}");
    assert!(first.contains("extension 0.1.0 | host 0.1.0"), "{out}");
    assert!(!out.contains("warning"), "{out}");
    assert!(!stale.exists(), "stale socket was not removed");

    let out = run_ok(&home.0, &["--json", "instances"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["pid"], host.id());

    // snapshot (text and JSON)
    let out = run_ok(&home.0, &["snapshot"]);
    assert!(
        out.starts_with("# tab-triage snapshot: instance work ("),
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
    assert!(
        out.contains("2 windows, 4 tabs, 1 group, 1 duplicate set"),
        "{out}"
    );
    assert!(out.contains("    101 | Terraform docs | "), "{out}");
    assert!(config.join("work").is_dir());
    assert!(!config.join("work/MEMORY.md").exists());
    // What the snapshot showed is kept for the stale-tab check.
    let snapshots = home.0.join(".local/state/tab-triage/snapshots");
    let cached: Value = serde_json::from_slice(
        &std::fs::read(snapshots.join(format!("{INSTANCE_ID}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(cached["browserRun"], "run-1");
    assert_eq!(cached["urls"]["102"], "https://example.com/a#x");
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&snapshots).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);

    let out = run_ok(&home.0, &["-i", "wo", "--json", "snapshot"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["context"]["global"]["content"],
        "Never close pinned tabs.\n"
    );
    assert_eq!(v["context"]["memory"]["content"], Value::Null);
    assert_eq!(v["snapshot"]["tabs"].as_array().unwrap().len(), 4);

    // propose / apply
    let out = run_ok(
        &home.0,
        &["propose", "close", "--why", "old tabs", "101", "102"],
    );
    assert_eq!(out, "b1 pending close: 2 tabs\n");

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
    let out = wait_output(child, "apply --file");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "b2 applied group as \"T\" blue: 1 tab\nb3 applied update_group 12 collapsed=true\n"
    );

    // Invalid file input is rejected before reaching the host.
    let mut child = cli(&home.0)
        .args(["propose", "--file", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"rationale": "r", "action": {"type": "group", "title": "T", "color": "bleu"}, "tabs": [1]}"#)
        .unwrap();
    let out = wait_output(child, "propose --file");
    assert!(!out.status.success());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("batch 1: action: color \"bleu\" is not a colour"),
        "{err}"
    );

    // A tab that changed since the snapshot: the extension's message, then a hint.
    let child = cli(&home.0)
        .args(["propose", "close", "--why", "r", "103"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = wait_output(child, "propose stale");
    assert!(!out.status.success());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.ends_with(
            "tab 103: expected https://example.com/a, now https://example.com/b\n\
             take a new snapshot (tab-triage snapshot) and decide again, or pass --force to act anyway\n"
        ),
        "{err}"
    );
    // --force (before or after the action) sends no expect.
    assert_eq!(
        run_ok(
            &home.0,
            &["propose", "--force", "close", "--why", "r", "103"]
        ),
        "b4 pending close: 1 tab\n"
    );
    assert_eq!(
        run_ok(&home.0, &["apply", "close", "--force", "--why", "r", "103"]),
        "b5 applied close: 1 tab\n"
    );
    // No saved snapshot: no expect.
    std::fs::remove_dir_all(&snapshots).unwrap();
    run_ok(&home.0, &["propose", "close", "--why", "r", "101"]);

    // Unknown methods come back as errors with a non-zero exit.
    let child = cli(&home.0)
        .args(["review"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = wait_output(child, "review");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown_method"));

    // Concurrent requests answered out of order reach the right client.
    let spawn_content = |tab: &str| {
        cli(&home.0)
            .args(["content", tab])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = spawn_content("1");
    let b = spawn_content("2");
    let out_a = wait_output(a, "content 1");
    let out_b = wait_output(b, "content 2");
    let text_a = String::from_utf8(out_a.stdout).unwrap();
    let text_b = String::from_utf8(out_b.stdout).unwrap();
    assert!(out_a.status.success() && out_b.status.success());
    assert_eq!(
        text_a,
        "tab 1 | Tab 1\nhttps://tab/1\nchars 13/13\ntext of tab 1\n"
    );
    assert!(text_b.ends_with("text of tab 2\n"), "{text_b}");

    // rename updates whoami through the renamed event
    assert_eq!(run_ok(&home.0, &["rename", "home"]), "renamed to home\n");
    assert!(run_ok(&home.0, &["instances"]).starts_with("home | "));

    // A second instance with the same name: `instances` warns about both.
    let mut other = Command::new(BIN)
        .arg(ORIGIN)
        .env("HOME", &home.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut other_in = other.stdin.take().unwrap();
    let mut other_out = other.stdout.take().unwrap();
    write_frame(
        &mut other_in,
        &json!({"event": "hello", "instanceId": "9d8e7f60-0000-4000-8000-000000000002", "name": "home",
                "extensionVersion": "0.1.0", "email": null, "userAgent": "test"}),
    );
    assert_eq!(
        read_frame(&mut other_out).expect("welcome")["event"],
        "welcome"
    );
    let other_sock = home.run_dir().join(format!("{}.sock", other.id()));
    while !other_sock.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = run_ok(&home.0, &["instances"]);
    assert!(
        out.contains("another connected instance is also named home; give this one its own name with `tab-triage -i 4f1c2b9e rename <name>`"),
        "{out}"
    );
    assert!(
        out.contains("`tab-triage -i 9d8e7f60 rename <name>`"),
        "{out}"
    );
    drop(other_in);
    assert!(wait_output(other, "second host").status.success());

    // Browser closes the port: the host exits and removes its socket.
    drop(to_host.lock().unwrap().take());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = host.try_wait().unwrap() {
            assert!(status.success(), "host exited with {status}");
            break;
        }
        if Instant::now() > deadline {
            let _ = host.kill();
            panic!("host did not exit after stdin closed");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!sock.exists(), "socket not removed on exit");
    let (methods, submits) = ext.join().unwrap();
    assert!(
        !methods.contains(&"whoami".to_string()),
        "whoami must be answered by the host"
    );

    // After a snapshot, submits carry what it showed for exactly the named tabs.
    let expects: Vec<&Value> = submits.iter().map(|p| &p["expect"]).collect();
    assert_eq!(
        *expects[0],
        json!({"browserRun": "run-1", "urls": {
            "101": "https://developer.hashicorp.com/terraform",
            "102": "https://example.com/a#x"}})
    );
    assert_eq!(
        *expects[1],
        json!({"browserRun": "run-1", "urls": {"101": "https://developer.hashicorp.com/terraform"}})
    );
    assert_eq!(expects[2]["urls"]["103"], "https://example.com/a");
    assert_eq!(expects[3], &Value::Null, "--force sends no expect");
    assert_eq!(expects[4], &Value::Null, "--force sends no expect");
    assert_eq!(expects[5], &Value::Null, "no saved snapshot, no expect");
    assert_eq!(submits.len(), 6);

    let out = run_ok(&home.0, &["instances"]);
    assert!(out.starts_with("no instances connected"), "{out}");
}
