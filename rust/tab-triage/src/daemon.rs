//! The daemon: every instance's extension connects to it over WebSocket on
//! 127.0.0.1, and the CLI talks to it over one unix socket. It relays CLI
//! requests to the instance they name and holds nothing durable.
//!
//! One thread per WebSocket owns that socket. It polls the socket with a short
//! read timeout and, between reads, sends what CLI threads queued for it.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use crate::auth;
use crate::client::InstanceInfo;
use crate::format::{local_datetime, now_ms};
use crate::pairing;
use crate::paths::{Paths, VERSION, allowed_origin};
use crate::slug::slugify;

macro_rules! log {
    ($($arg:tt)*) => {
        eprintln!("[{}] tab-triage daemon: {}", local_datetime(now_ms()), format!($($arg)*))
    };
}

/// Idle time before the daemon exits, unless `TAB_TRIAGE_IDLE_SECS` says otherwise.
pub const DEFAULT_IDLE: Duration = Duration::from_secs(30 * 60);
const PING_EVERY: Duration = Duration::from_secs(20);
const SILENCE_LIMIT: Duration = Duration::from_secs(60);
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);
/// How long a WebSocket thread waits for incoming data before checking its queue.
const POLL: Duration = Duration::from_millis(20);
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
/// Largest instance preferences file `prefs.set` writes, in bytes.
pub const MAX_PREFS: usize = 64 * 1024;

pub fn idle_from(var: Option<&str>) -> Duration {
    match var.map(str::trim).filter(|v| !v.is_empty()) {
        None => DEFAULT_IDLE,
        Some(v) => match v.parse::<u64>() {
            Ok(secs) => Duration::from_secs(secs),
            Err(_) => {
                log!("ignoring TAB_TRIAGE_IDLE_SECS={v:?}: not a number of seconds");
                DEFAULT_IDLE
            }
        },
    }
}

enum Out {
    Text(String),
    Close,
}

/// One WebSocket connection, as seen by the threads that relay through it.
struct Conn {
    id: u64,
    out: Sender<Out>,
    /// Relayed requests waiting for the extension's answer, by wire id. None
    /// once the connection is gone: nothing new may wait on it.
    pending: Mutex<Option<HashMap<u64, Sender<Value>>>>,
    next_id: AtomicU64,
}

impl Conn {
    fn new(id: u64) -> (Arc<Self>, Receiver<Out>) {
        let (out, rx) = channel();
        let conn = Self {
            id,
            out,
            pending: Mutex::new(Some(HashMap::new())),
            next_id: AtomicU64::new(1),
        };
        (Arc::new(conn), rx)
    }

    /// Fail every waiting request (their senders drop) and refuse new ones.
    fn fail_pending(&self) {
        self.pending.lock().unwrap().take();
    }

    /// Ask the owning thread to close the socket, and fail what waits on it.
    fn close(&self) {
        let _ = self.out.send(Out::Close);
        self.fail_pending();
    }
}

struct Entry {
    conn: Arc<Conn>,
    info: InstanceInfo,
}

struct Shared {
    port: u16,
    key: [u8; 32],
    /// Where the extension files and the per-instance context files live.
    paths: Paths,
    started: Instant,
    idle: Duration,
    /// Connected instances that said `hello`, by instance id.
    instances: Mutex<HashMap<String, Entry>>,
    next_conn: AtomicU64,
    in_flight: AtomicUsize,
    ws_threads: AtomicUsize,
    last_activity: Mutex<Instant>,
    stop: AtomicBool,
}

impl Shared {
    fn new(port: u16, key: [u8; 32], paths: Paths, idle: Duration) -> Self {
        Self {
            port,
            key,
            paths,
            started: Instant::now(),
            idle,
            instances: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            in_flight: AtomicUsize::new(0),
            ws_threads: AtomicUsize::new(0),
            last_activity: Mutex::new(Instant::now()),
            stop: AtomicBool::new(false),
        }
    }

    fn touch(&self) {
        *self.last_activity.lock().unwrap() = Instant::now();
    }

    fn idle_expired(&self) -> bool {
        self.in_flight.load(Ordering::SeqCst) == 0
            && self.last_activity.lock().unwrap().elapsed() >= self.idle
    }

    fn status(&self) -> Value {
        let mut list: Vec<InstanceInfo> = self
            .instances
            .lock()
            .unwrap()
            .values()
            .map(|e| e.info.clone())
            .collect();
        list.sort_by(|a, b| {
            (a.connected_at, &a.instance_id).cmp(&(b.connected_at, &b.instance_id))
        });
        json!({
            "version": VERSION,
            "pid": std::process::id(),
            "port": self.port,
            "uptimeMs": self.started.elapsed().as_millis() as u64,
            "idleExitMs": self.idle.as_millis() as u64,
            "instances": list,
        })
    }

    /// Whether an instance other than `except` has the slug of `name`.
    fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        let slug = slugify(name);
        name_taken_in(
            self.instances
                .lock()
                .unwrap()
                .values()
                .map(|e| (e.info.instance_id.as_str(), e.info.name.as_deref())),
            &slug,
            except,
        )
    }

    /// Record `conn` as `info.instance_id`, closing a connection it replaces.
    fn register(&self, conn: &Arc<Conn>, info: InstanceInfo) {
        let id = info.instance_id.clone();
        let old = self.instances.lock().unwrap().insert(
            id.clone(),
            Entry {
                conn: conn.clone(),
                info,
            },
        );
        if let Some(old) = old
            && old.conn.id != conn.id
        {
            log!("instance {id} reconnected; closing its previous connection");
            old.conn.close();
        }
    }

    /// Forget `instance_id` if it is still served by connection `conn_id`.
    fn unregister(&self, instance_id: &str, conn_id: u64) {
        let mut map = self.instances.lock().unwrap();
        if map.get(instance_id).is_some_and(|e| e.conn.id == conn_id) {
            map.remove(instance_id);
        }
    }

    /// The name key of `instance_id` while connection `conn_id` serves it:
    /// `Ok(None)` when it has no usable name, `Err` when it is not registered.
    fn key_of(&self, instance_id: &str, conn_id: u64) -> Result<Option<String>, ()> {
        match self.instances.lock().unwrap().get(instance_id) {
            Some(e) if e.conn.id == conn_id => Ok(e.info.key()),
            _ => Err(()),
        }
    }

    fn set_name(&self, instance_id: &str, conn_id: u64, name: Option<String>) {
        if let Some(e) = self.instances.lock().unwrap().get_mut(instance_id)
            && e.conn.id == conn_id
        {
            e.info.name = name;
        }
    }
}

/// `true` when some instance other than `except` is named `slug` (comparing
/// slugs, so a name stored unslugged still counts).
fn name_taken_in<'a>(
    instances: impl Iterator<Item = (&'a str, Option<&'a str>)>,
    slug: &str,
    except: Option<&str>,
) -> bool {
    if slug.is_empty() {
        return false;
    }
    instances
        .filter(|(id, _)| Some(*id) != except)
        .any(|(_, name)| name.is_some_and(|n| n == slug || slugify(n) == slug))
}

// ---------------------------------------------------------------------------
// Signals

static SIGNALLED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: libc::c_int) {
    SIGNALLED.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGHUP, handler);
    }
}

// ---------------------------------------------------------------------------
// Startup and shutdown

pub fn port_in_use_message(port: u16) -> String {
    format!(
        "port {port} on 127.0.0.1 is already in use, by another tab-triage daemon or some \
         other program. If it is another program, pick a free port with \
         `tab-triage setup --port <n>`"
    )
}

/// Run in the foreground until idle, `daemon.stop` or a signal.
pub fn run(paths: &Paths) -> Result<()> {
    let pairing_path = paths.pairing_file();
    let pairing = pairing::read(&pairing_path)?.with_context(|| {
        format!(
            "no pairing file at {}; run `tab-triage setup` first",
            pairing_path.display()
        )
    })?;
    let idle = idle_from(std::env::var("TAB_TRIAGE_IDLE_SECS").ok().as_deref());

    // The port is the lock: a second daemon stops here.
    let tcp = TcpListener::bind(("127.0.0.1", pairing.port)).map_err(|e| {
        if e.kind() == io::ErrorKind::AddrInUse {
            anyhow!(port_in_use_message(pairing.port))
        } else {
            anyhow!("listening on 127.0.0.1:{}: {e}", pairing.port)
        }
    })?;

    let run_dir = paths.run_dir();
    std::fs::create_dir_all(&run_dir).with_context(|| format!("creating {}", run_dir.display()))?;
    std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700))?;
    let sock_path = paths.daemon_socket();
    if sock_path.exists() {
        if UnixStream::connect(&sock_path).is_ok() {
            bail!(
                "another daemon already answers on {}; stop it with `tab-triage daemon stop`",
                sock_path.display()
            );
        }
        let _ = std::fs::remove_file(&sock_path);
    }
    let unix = UnixListener::bind(&sock_path)
        .with_context(|| format!("binding {}", sock_path.display()))?;
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;
    install_signal_handlers();

    let shared = Arc::new(Shared::new(
        pairing.port,
        pairing.secret,
        paths.clone(),
        idle,
    ));
    log!(
        "started: version {VERSION}, pid {}, ws://127.0.0.1:{}/link, socket {}, idle exit after {}s",
        std::process::id(),
        pairing.port,
        sock_path.display(),
        idle.as_secs()
    );

    {
        let shared = shared.clone();
        std::thread::spawn(move || accept_ws(&shared, tcp));
    }
    {
        let shared = shared.clone();
        std::thread::spawn(move || accept_cli(&shared, unix));
    }

    loop {
        std::thread::sleep(Duration::from_millis(50));
        if SIGNALLED.load(Ordering::SeqCst) {
            log!("signal received; exiting");
            break;
        }
        if shared.stop.load(Ordering::SeqCst) {
            log!("stop requested; exiting");
            break;
        }
        if shared.idle_expired() {
            log!("idle for {}s; exiting", shared.idle.as_secs());
            break;
        }
    }
    shutdown(&shared, &sock_path);
    Ok(())
}

/// Remove the socket, close every WebSocket and fail outstanding relays, then
/// give the threads a moment to write their last words.
fn shutdown(shared: &Shared, sock_path: &Path) {
    let _ = std::fs::remove_file(sock_path);
    let entries: Vec<Arc<Conn>> = shared
        .instances
        .lock()
        .unwrap()
        .drain()
        .map(|(_, e)| e.conn)
        .collect();
    for conn in entries {
        conn.close();
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while (shared.in_flight.load(Ordering::SeqCst) > 0
        || shared.ws_threads.load(Ordering::SeqCst) > 0)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------
// CLI side: one request per unix socket connection

fn accept_cli(shared: &Arc<Shared>, listener: UnixListener) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let shared = shared.clone();
                std::thread::spawn(move || {
                    if let Err(e) = serve_cli(&shared, stream) {
                        log!("cli connection: {e:#}");
                    }
                });
            }
            Err(e) => log!("accept on the socket: {e}"),
        }
    }
}

/// Counts a CLI request as in flight while alive.
struct InFlight<'a>(&'a Shared);

impl<'a> InFlight<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared.in_flight.fetch_add(1, Ordering::SeqCst);
        shared.touch();
        Self(shared)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.touch();
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

fn serve_cli(shared: &Shared, stream: UnixStream) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let stop_after;
    {
        let _guard = InFlight::new(shared);
        let (response, stop) = respond(shared, &line);
        stop_after = stop;
        let mut out = stream;
        let mut text = serde_json::to_string(&response)?;
        text.push('\n');
        out.write_all(text.as_bytes())?;
        out.flush()?;
    }
    if stop_after {
        shared.stop.store(true, Ordering::SeqCst);
    }
    Ok(())
}

fn error_response(id: &Value, code: &str, message: &str) -> Value {
    json!({"id": id, "error": {"code": code, "message": message}})
}

/// Answer one CLI request. The flag asks the daemon to exit afterwards.
fn respond(shared: &Shared, line: &str) -> (Value, bool) {
    let req: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("request is not JSON: {e}");
            return (error_response(&Value::Null, "invalid_params", &msg), false);
        }
    };
    let client_id = req.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        let resp = error_response(&client_id, "invalid_params", "request has no method");
        return (resp, false);
    };
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
    match method {
        "daemon.status" => (json!({"id": client_id, "result": shared.status()}), false),
        "daemon.stop" => (json!({"id": client_id, "result": {}}), true),
        m if m.starts_with("daemon.") => {
            let msg = format!("unknown daemon method {m}");
            (error_response(&client_id, "unknown_method", &msg), false)
        }
        _ => {
            let Some(instance) = req.get("instance").and_then(Value::as_str) else {
                let msg = format!("{method} needs an \"instance\" (an instance id)");
                return (error_response(&client_id, "invalid_params", &msg), false);
            };
            if method == "instance.rename"
                && let Some(name) = params.get("name").and_then(Value::as_str)
                && shared.name_taken(name, Some(instance))
            {
                let msg = format!(
                    "another connected instance is already named {}",
                    slugify(name)
                );
                return (error_response(&client_id, "invalid_params", &msg), false);
            }
            (relay(shared, &client_id, instance, method, params), false)
        }
    }
}

fn relay(shared: &Shared, client_id: &Value, instance: &str, method: &str, params: Value) -> Value {
    let conn = shared
        .instances
        .lock()
        .unwrap()
        .get(instance)
        .map(|e| e.conn.clone());
    let Some(conn) = conn else {
        let msg = format!("instance {instance} is not connected");
        return error_response(client_id, "extension_disconnected", &msg);
    };
    let wire_id = conn.next_id.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = channel();
    let queued = match conn.pending.lock().unwrap().as_mut() {
        Some(pending) => {
            pending.insert(wire_id, tx);
            true
        }
        None => false,
    };
    let msg = json!({"id": wire_id, "method": method, "params": params});
    if !queued || conn.out.send(Out::Text(msg.to_string())).is_err() {
        let msg = format!("instance {instance} is not connected");
        return error_response(client_id, "extension_disconnected", &msg);
    }
    match rx.recv() {
        Ok(mut reply) => {
            if method == "instance.rename"
                && let Some(name) = reply.pointer("/result/name").and_then(Value::as_str)
            {
                shared.set_name(instance, conn.id, Some(name.to_string()));
            }
            if let Some(obj) = reply.as_object_mut() {
                obj.insert("id".into(), client_id.clone());
            }
            reply
        }
        Err(_) => error_response(
            client_id,
            "extension_disconnected",
            &format!("instance {instance} went away before answering"),
        ),
    }
}

// ---------------------------------------------------------------------------
// Extension side: one thread per WebSocket

fn accept_ws(shared: &Arc<Shared>, listener: TcpListener) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let shared = shared.clone();
                shared.ws_threads.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let peer = stream
                        .peer_addr()
                        .map(|a| a.to_string())
                        .unwrap_or_default();
                    if let Err(e) = serve_ws(&shared, stream) {
                        log!("websocket {peer}: {e:#}");
                    }
                    shared.ws_threads.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) => log!("accept on the port: {e}"),
        }
    }
}

/// The upgrade is allowed only at `/link` from the extension's origin.
fn check_upgrade(req: &Request, resp: Response) -> Result<Response, ErrorResponse> {
    let origin = req
        .headers()
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if req.uri().path() == "/link" && origin == allowed_origin() {
        return Ok(resp);
    }
    let mut refusal = ErrorResponse::new(Some("forbidden\n".to_string()));
    *refusal.status_mut() = tungstenite::http::StatusCode::FORBIDDEN;
    Err(refusal)
}

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE))
}

fn is_timeout(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io)
        if matches!(io.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
}

fn serve_ws(shared: &Shared, stream: TcpStream) -> Result<()> {
    stream.set_read_timeout(Some(HANDSHAKE_LIMIT))?;
    stream.set_write_timeout(Some(HANDSHAKE_LIMIT))?;
    let _ = stream.set_nodelay(true);
    let mut ws = tungstenite::accept_hdr_with_config(stream, check_upgrade, Some(ws_config()))
        .map_err(|e| anyhow!("upgrade refused or failed: {e}"))?;
    ws.get_mut().set_read_timeout(Some(POLL))?;
    // A stuck reader must not hang this thread forever on a write.
    ws.get_mut().set_write_timeout(Some(SILENCE_LIMIT))?;

    let (conn, rx) = Conn::new(shared.next_conn.fetch_add(1, Ordering::SeqCst));
    let mut link = Link::new(conn.clone());
    let result = pump(shared, &mut ws, &mut link, &rx);
    if let Some(id) = &link.instance_id {
        shared.unregister(id, conn.id);
        log!("instance {id} disconnected");
    }
    conn.fail_pending();
    let _ = ws.close(None);
    let _ = ws.flush();
    result
}

fn send(ws: &mut WebSocket<TcpStream>, v: &Value) -> Result<()> {
    ws.send(Message::text(v.to_string()))
        .context("sending to the extension")
}

/// Read and write until the connection ends.
fn pump(
    shared: &Shared,
    ws: &mut WebSocket<TcpStream>,
    link: &mut Link,
    rx: &Receiver<Out>,
) -> Result<()> {
    let opened = Instant::now();
    let mut last_heard = Instant::now();
    let mut last_ping = Instant::now();
    loop {
        loop {
            match rx.try_recv() {
                Ok(Out::Text(text)) => ws
                    .send(Message::text(text))
                    .context("sending to the extension")?,
                Ok(Out::Close) => return Ok(()),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        if shared.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        if !link.authenticated() {
            if opened.elapsed() >= HANDSHAKE_LIMIT {
                bail!(
                    "handshake not finished within {}s",
                    HANDSHAKE_LIMIT.as_secs()
                );
            }
        } else {
            if last_heard.elapsed() >= SILENCE_LIMIT {
                bail!("silent for {}s; dropping", SILENCE_LIMIT.as_secs());
            }
            if last_ping.elapsed() >= PING_EVERY {
                send(ws, &json!({"event": "ping"}))?;
                last_ping = Instant::now();
            }
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                last_heard = Instant::now();
                match link.on_text(shared, text.as_str()) {
                    Step::Nothing => {}
                    Step::Reply(v) => send(ws, &v)?,
                    Step::Close(why) => bail!("{why}"),
                }
            }
            Ok(Message::Binary(_)) => {
                if !link.authenticated() {
                    bail!("binary message before the handshake finished");
                }
                last_heard = Instant::now();
                log!("ignoring a binary message");
            }
            Ok(Message::Ping(_) | Message::Pong(_)) => last_heard = Instant::now(),
            Ok(Message::Close(_) | Message::Frame(_)) => {}
            Err(e) if is_timeout(&e) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                return Ok(());
            }
            Err(e) => return Err(e).context("reading from the extension"),
        }
    }
}

enum Phase {
    /// Waiting for `auth.hello`.
    Hello,
    /// Challenge sent; waiting for `auth.proof`.
    Proof {
        client: String,
        server: String,
    },
    Authenticated,
}

enum Step {
    Nothing,
    Reply(Value),
    Close(String),
}

/// One connection's protocol state: the handshake, then events and requests.
struct Link {
    conn: Arc<Conn>,
    phase: Phase,
    instance_id: Option<String>,
}

impl Link {
    fn new(conn: Arc<Conn>) -> Self {
        Self {
            conn,
            phase: Phase::Hello,
            instance_id: None,
        }
    }

    fn authenticated(&self) -> bool {
        matches!(self.phase, Phase::Authenticated)
    }

    fn on_text(&mut self, shared: &Shared, text: &str) -> Step {
        let msg: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) if self.authenticated() => {
                log!("ignoring a message that is not JSON: {e}");
                return Step::Nothing;
            }
            Err(_) => return Step::Close("message before the handshake is not JSON".into()),
        };
        let event = msg.get("event").and_then(Value::as_str);
        match &self.phase {
            Phase::Hello => {
                let nonce = msg.get("nonce").and_then(Value::as_str);
                match (event, nonce) {
                    (Some("auth.hello"), Some(nonce)) if auth::is_nonce(nonce) => {
                        let server = match auth::new_nonce() {
                            Ok(n) => n,
                            Err(e) => return Step::Close(format!("{e:#}")),
                        };
                        let proof = auth::daemon_proof(&shared.key, nonce, &server);
                        let reply =
                            json!({"event": "auth.challenge", "nonce": server, "proof": proof});
                        self.phase = Phase::Proof {
                            client: nonce.to_string(),
                            server,
                        };
                        Step::Reply(reply)
                    }
                    _ => Step::Close("expected auth.hello with a nonce first".into()),
                }
            }
            Phase::Proof { client, server } => {
                let proof = msg.get("proof").and_then(Value::as_str);
                match (event, proof) {
                    (Some("auth.proof"), Some(proof))
                        if auth::verify_extension_proof(&shared.key, client, server, proof) =>
                    {
                        self.phase = Phase::Authenticated;
                        Step::Nothing
                    }
                    (Some("auth.proof"), _) => {
                        Step::Close("wrong proof: the extension does not hold the secret".into())
                    }
                    _ => Step::Close("expected auth.proof".into()),
                }
            }
            Phase::Authenticated => self.on_message(shared, &msg, event),
        }
    }

    fn on_message(&mut self, shared: &Shared, msg: &Value, event: Option<&str>) -> Step {
        let str_field = |k: &str| msg.get(k).and_then(Value::as_str).map(str::to_string);
        if let Some(event) = event {
            match event {
                "hello" => {
                    let Some(id) = str_field("instanceId").filter(|s| !s.is_empty()) else {
                        return Step::Close("hello without an instanceId".into());
                    };
                    if let Some(prev) = self.instance_id.take()
                        && prev != id
                    {
                        shared.unregister(&prev, self.conn.id);
                    }
                    let info = InstanceInfo {
                        instance_id: id.clone(),
                        name: str_field("name"),
                        browser: str_field("browser"),
                        extension_version: str_field("extensionVersion"),
                        connected_at: Some(now_ms() as u64),
                    };
                    log!(
                        "instance {id} connected: name {:?}, browser {:?}, extension {:?}",
                        info.name,
                        info.browser,
                        info.extension_version
                    );
                    let disk = disk_version(&shared.paths.extension_dir());
                    let reply = welcome(disk.as_deref(), info.extension_version.as_deref());
                    shared.register(&self.conn, info);
                    self.instance_id = Some(id);
                    return Step::Reply(reply);
                }
                "renamed" => {
                    if let Some(id) = &self.instance_id {
                        shared.set_name(id, self.conn.id, str_field("name"));
                    }
                }
                "pong" => {}
                other => log!("ignoring event {other:?}"),
            }
            return Step::Nothing;
        }
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            let id = msg.get("id").cloned().unwrap_or(Value::Null);
            return Step::Reply(self.extension_request(shared, &id, method, msg.get("params")));
        }
        if msg.get("result").is_some() || msg.get("error").is_some() {
            let Some(wire_id) = msg.get("id").and_then(Value::as_u64) else {
                log!("ignoring a response without a numeric id");
                return Step::Nothing;
            };
            let waiter = self
                .conn
                .pending
                .lock()
                .unwrap()
                .as_mut()
                .and_then(|p| p.remove(&wire_id));
            match waiter {
                Some(tx) => {
                    let _ = tx.send(msg.clone());
                }
                None => log!("response for unknown id {wire_id}"),
            }
            return Step::Nothing;
        }
        log!("ignoring a message without event, method or result");
        Step::Nothing
    }

    /// Requests the extension makes of the daemon.
    fn extension_request(
        &self,
        shared: &Shared,
        id: &Value,
        method: &str,
        params: Option<&Value>,
    ) -> Value {
        // The user is at the review page: that counts as activity.
        shared.touch();
        match method {
            "prefs.get" | "prefs.set" => self.prefs(shared, id, method, params),
            "name.check" => {
                let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                    return error_response(id, "invalid_params", "name.check needs a name");
                };
                let slug = slugify(name);
                let available = !shared.name_taken(&slug, self.instance_id.as_deref());
                json!({"id": id, "result": {"name": slug, "available": available}})
            }
            other => error_response(id, "unknown_method", &format!("unknown method {other}")),
        }
    }

    /// `prefs.get` / `prefs.set`: this connection's own instance preferences
    /// file, the one the CLI's snapshot prints. No path comes from the caller.
    fn prefs(&self, shared: &Shared, id: &Value, method: &str, params: Option<&Value>) -> Value {
        let key = match &self.instance_id {
            Some(inst) => shared.key_of(inst, self.conn.id),
            None => Err(()),
        };
        let key = match key {
            Ok(Some(key)) => key,
            Ok(None) => {
                return error_response(
                    id,
                    "invalid_params",
                    "this profile has no name yet, so it has no preferences file; name the profile first",
                );
            }
            Err(()) => {
                return error_response(
                    id,
                    "invalid_params",
                    &format!("{method} needs a hello from the instance first"),
                );
            }
        };
        let path = shared.paths.instance_agents(&key);
        let shown = shared.paths.tilde(&path);
        if method == "prefs.get" {
            return match std::fs::read_to_string(&path) {
                Ok(text) => json!({"id": id, "result": {"path": shown, "content": text}}),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    json!({"id": id, "result": {"path": shown, "content": null}})
                }
                Err(e) => error_response(id, "internal", &format!("reading {shown}: {e}")),
            };
        }
        let Some(content) = params
            .and_then(|p| p.get("content"))
            .and_then(Value::as_str)
        else {
            return error_response(id, "invalid_params", "prefs.set needs a content string");
        };
        if content.len() > MAX_PREFS {
            let msg = format!(
                "preferences are {} bytes; the limit is {MAX_PREFS}",
                content.len()
            );
            return error_response(id, "invalid_params", &msg);
        }
        match write_atomic(&path, content.as_bytes()) {
            Ok(()) => {
                log!("instance {key}: wrote {shown}");
                json!({"id": id, "result": {"path": shown}})
            }
            Err(e) => error_response(id, "internal", &format!("writing {shown}: {e:#}")),
        }
    }
}

/// Write `path` through a temporary file in the same directory and a rename,
/// so a reader never sees half a file. Creates the directory.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().context("no parent directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let tmp = dir.join(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let written = (|| -> io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(Into::into)
}

fn welcome(disk_version: Option<&str>, extension_version: Option<&str>) -> Value {
    let reload = disk_version.is_some_and(|v| Some(v) != extension_version);
    json!({
        "event": "welcome",
        "daemonVersion": VERSION,
        "reload": reload,
        "diskVersion": disk_version,
    })
}

fn disk_version(extension_dir: &Path) -> Option<String> {
    let text = std::fs::read(extension_dir.join("manifest.json")).ok()?;
    let v: Value = serde_json::from_slice(&text).ok()?;
    v.get("version")?.as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const SECRET: [u8; 32] = [9; 32];

    fn shared() -> Shared {
        Shared::new(
            1,
            SECRET,
            Paths {
                home: PathBuf::from("/nonexistent"),
            },
            Duration::from_secs(60),
        )
    }

    fn link(shared: &Shared) -> (Link, Receiver<Out>) {
        let (conn, rx) = Conn::new(shared.next_conn.fetch_add(1, Ordering::SeqCst));
        (Link::new(conn), rx)
    }

    fn reply(step: Step) -> Value {
        match step {
            Step::Reply(v) => v,
            Step::Nothing => panic!("expected a reply, got nothing"),
            Step::Close(why) => panic!("expected a reply, got close: {why}"),
        }
    }

    fn closes(step: Step) -> bool {
        matches!(step, Step::Close(_))
    }

    /// Run the handshake and say hello as `id` named `name`.
    fn connect(shared: &Shared, id: &str, name: Option<&str>) -> (Link, Receiver<Out>) {
        let (mut l, rx) = link(shared);
        let client = "00112233445566778899aabbccddeeff";
        let challenge = reply(l.on_text(
            shared,
            &json!({"event": "auth.hello", "nonce": client}).to_string(),
        ));
        assert_eq!(challenge["event"], "auth.challenge");
        let server = challenge["nonce"].as_str().unwrap().to_string();
        assert!(auth::is_nonce(&server));
        assert_eq!(
            challenge["proof"],
            auth::daemon_proof(&SECRET, client, &server)
        );
        let proof = auth::extension_proof(&SECRET, client, &server);
        assert!(matches!(
            l.on_text(
                shared,
                &json!({"event": "auth.proof", "proof": proof}).to_string()
            ),
            Step::Nothing
        ));
        let w = reply(
            l.on_text(
                shared,
                &json!({"event": "hello", "instanceId": id, "name": name,
                    "extensionVersion": VERSION, "browser": "Chromium"})
                .to_string(),
            ),
        );
        assert_eq!(w["event"], "welcome");
        (l, rx)
    }

    #[test]
    fn handshake_refuses_anything_out_of_order() {
        let s = shared();
        let hello = json!({"event": "hello", "instanceId": "x"}).to_string();
        let (mut l, _rx) = link(&s);
        assert!(closes(l.on_text(&s, &hello)));
        let (mut l, _rx) = link(&s);
        assert!(closes(l.on_text(&s, "not json")));
        let (mut l, _rx) = link(&s);
        assert!(closes(l.on_text(
            &s,
            &json!({"event": "auth.hello", "nonce": "short"}).to_string()
        )));

        // A proof made with another key closes the socket.
        let (mut l, _rx) = link(&s);
        let client = "00112233445566778899aabbccddeeff";
        let c = reply(l.on_text(
            &s,
            &json!({"event": "auth.hello", "nonce": client}).to_string(),
        ));
        let wrong = auth::extension_proof(&[1; 32], client, c["nonce"].as_str().unwrap());
        assert!(closes(l.on_text(
            &s,
            &json!({"event": "auth.proof", "proof": wrong}).to_string()
        )));
        // A request instead of the proof closes it too.
        let (mut l, _rx) = link(&s);
        reply(l.on_text(
            &s,
            &json!({"event": "auth.hello", "nonce": client}).to_string(),
        ));
        assert!(closes(l.on_text(
            &s,
            &json!({"id": "x1", "method": "name.check", "params": {"name": "a"}}).to_string()
        )));
        assert!(s.instances.lock().unwrap().is_empty());
    }

    #[test]
    fn hello_registers_and_name_check_answers() {
        let s = shared();
        let (mut work, _rx1) = connect(&s, "id-work", Some("work"));
        let (_home, _rx2) = connect(&s, "id-home", None);
        let status = s.status();
        assert_eq!(status["instances"].as_array().unwrap().len(), 2);
        assert_eq!(status["version"], VERSION);
        assert_eq!(status["idleExitMs"], 60_000);

        let check = |l: &mut Link, name: &str| {
            reply(l.on_text(
                &s,
                &json!({"id": "x1", "method": "name.check", "params": {"name": name}}).to_string(),
            ))
        };
        // Its own name is available to itself.
        assert_eq!(
            check(&mut work, "Work"),
            json!({"id": "x1", "result": {"name": "work", "available": true}})
        );
        let (mut other, _rx3) = connect(&s, "id-other", None);
        assert_eq!(
            check(&mut other, "Work"),
            json!({"id": "x1", "result": {"name": "work", "available": false}})
        );
        assert_eq!(check(&mut other, "home")["result"]["available"], true);
        let unknown = reply(other.on_text(
            &s,
            &json!({"id": "x2", "method": "nope", "params": {}}).to_string(),
        ));
        assert_eq!(unknown["error"]["code"], "unknown_method");
        assert_eq!(unknown["id"], "x2");

        // renamed updates the listing.
        other.on_text(
            &s,
            &json!({"event": "renamed", "name": "spare"}).to_string(),
        );
        assert_eq!(
            s.instances.lock().unwrap()["id-other"].info.name.as_deref(),
            Some("spare")
        );
    }

    #[test]
    fn same_instance_id_replaces_the_old_connection() {
        let s = shared();
        let (first, rx1) = connect(&s, "same", Some("a"));
        let (second, _rx2) = connect(&s, "same", Some("a"));
        assert!(matches!(rx1.try_recv(), Ok(Out::Close)));
        assert!(first.conn.pending.lock().unwrap().is_none());
        assert_eq!(s.instances.lock().unwrap()["same"].conn.id, second.conn.id);
        // The old connection's cleanup leaves the new registration alone.
        s.unregister("same", first.conn.id);
        assert_eq!(s.instances.lock().unwrap().len(), 1);
        s.unregister("same", second.conn.id);
        assert!(s.instances.lock().unwrap().is_empty());
    }

    #[test]
    fn cli_requests() {
        let s = shared();
        let (_work, _rx1) = connect(&s, "id-work", Some("work"));
        let (_home, _rx2) = connect(&s, "id-home", Some("home"));
        let req = |v: Value| respond(&s, &v.to_string());

        let (v, stop) = req(json!({"id": 7, "method": "daemon.status"}));
        assert!(!stop);
        assert_eq!(v["id"], 7);
        let mut ids: Vec<&str> = v["result"]["instances"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["instanceId"].as_str().unwrap())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, ["id-home", "id-work"]);
        let (v, stop) = req(json!({"id": 8, "method": "daemon.stop"}));
        assert!(stop);
        assert_eq!(v, json!({"id": 8, "result": {}}));

        let (v, _) = req(json!({"id": 1, "method": "snapshot", "params": {}}));
        assert_eq!(v["error"]["code"], "invalid_params");
        let (v, _) = req(json!({"id": 1, "method": "snapshot", "instance": "gone"}));
        assert_eq!(v["error"]["code"], "extension_disconnected");
        // A rename onto another instance's name is refused without relaying.
        let (v, _) = req(
            json!({"id": 2, "method": "instance.rename", "instance": "id-home", "params": {"name": "WORK"}}),
        );
        assert_eq!(v["error"]["code"], "invalid_params");
        assert!(
            v["error"]["message"].as_str().unwrap().contains("work"),
            "{v}"
        );
        assert_eq!(respond(&s, "garbage").0["error"]["code"], "invalid_params");
    }

    #[test]
    fn relay_rewrites_ids_and_fails_on_disconnect() {
        let s = Arc::new(shared());
        let (mut l, rx) = connect(&s, "id-work", Some("work"));
        let s2 = s.clone();
        let cli = std::thread::spawn(move || {
            respond(
                &s2,
                &json!({"id": 42, "method": "snapshot", "instance": "id-work", "params": {}})
                    .to_string(),
            )
            .0
        });
        let Ok(Out::Text(sent)) = rx.recv_timeout(Duration::from_secs(5)) else {
            panic!("nothing relayed");
        };
        let sent: Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(sent["method"], "snapshot");
        assert!(sent.get("instance").is_none());
        let wire = sent["id"].as_u64().unwrap();
        l.on_text(&s, &json!({"id": wire, "result": {"ok": 1}}).to_string());
        assert_eq!(cli.join().unwrap(), json!({"id": 42, "result": {"ok": 1}}));

        let s2 = s.clone();
        let cli = std::thread::spawn(move || {
            respond(
                &s2,
                &json!({"id": 43, "method": "wait", "instance": "id-work"}).to_string(),
            )
            .0
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // The connection ends before answering.
        l.conn.fail_pending();
        let v = cli.join().unwrap();
        assert_eq!(v["error"]["code"], "extension_disconnected");
        assert_eq!(v["id"], 43);
    }

    #[test]
    fn extension_requests_count_as_activity() {
        let s = shared();
        let (mut l, _rx) = connect(&s, "id-x", None);
        *s.last_activity.lock().unwrap() = Instant::now()
            .checked_sub(Duration::from_secs(120))
            .unwrap();
        assert!(s.idle_expired());
        // An unnamed instance has no preferences file, but asking is activity.
        let v = reply(l.on_text(
            &s,
            &json!({"id": "x1", "method": "prefs.get", "params": {}}).to_string(),
        ));
        assert_eq!(v["error"]["code"], "invalid_params");
        assert!(!s.idle_expired());
    }

    #[test]
    fn welcome_reload_logic() {
        let w = welcome(Some("0.2.0"), Some("0.2.0"));
        assert_eq!(w["reload"], false);
        assert_eq!(w["daemonVersion"], VERSION);
        assert_eq!(w["diskVersion"], "0.2.0");
        assert_eq!(welcome(Some("0.3.0"), Some("0.2.0"))["reload"], true);
        let w = welcome(None, Some("0.2.0"));
        assert_eq!(w["reload"], false);
        assert_eq!(w["diskVersion"], Value::Null);
    }

    #[test]
    fn idle_setting() {
        assert_eq!(idle_from(None), DEFAULT_IDLE);
        assert_eq!(idle_from(Some("")), DEFAULT_IDLE);
        assert_eq!(idle_from(Some("5")), Duration::from_secs(5));
        assert_eq!(idle_from(Some("x")), DEFAULT_IDLE);
    }

    #[test]
    fn names_compare_by_slug() {
        let list = [("a", Some("work")), ("b", Some("Home Office")), ("c", None)];
        let taken = |slug: &str, except| name_taken_in(list.iter().copied(), slug, except);
        assert!(taken("work", None));
        assert!(!taken("work", Some("a")));
        assert!(taken("home-office", None));
        assert!(!taken("", None));
        assert!(!taken("other", None));
    }
}
