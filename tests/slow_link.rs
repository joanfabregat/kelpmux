//! Slow-link measurements (#157): the bytes and records a browser receives
//! through `kelpmux web-bridge` in typical scenarios, with each of the
//! slow-link opt-ins (`update-delta`, `screen-edits`, `update-acks`) and
//! without, and what OpenSSH's `Compression=yes` makes of them.
//!
//! Each scenario drives a disposable server through a direct stream
//! connection (the driver, not measured), which owns the panes' leases and
//! types into them, while real `kelpmux web-bridge` processes observe the
//! same panes, one per client mode, the way a browser does: Hello, the
//! Welcome opt-ins (the client core's and `connection.ts`'s), Subscribe,
//! and the client core's update acknowledgements. Every record a bridge
//! writes is counted with its four-byte frame, as the browser's SSH channel
//! receives it, decoded by the browser's client core (`kelpclient::Client`)
//! so that every mode must converge on exactly the server's screens and on
//! the metadata of the mode without opt-ins, and run through one zlib
//! stream flushed after each record, as OpenSSH compresses a session.
//! Every mode sees the same workload at the same time, so their numbers
//! compare directly. Run `cargo test --test slow_link -- --nocapture` to
//! print the tables, and add `--ignored` for the simulated 512 kbit/s link.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Notifications a long-lived workspace keeps (the server sends the latest
/// 128 in every update).
const NOTIFICATIONS: usize = 128;
/// Terminals open in the workspace.
const PANES: u64 = 8;
/// Projects in the user configuration (the web client polls it).
const PROJECTS: usize = 6;

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut framed = (payload.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(payload);
    framed
}
fn read_frame(reader: &mut impl Read) -> Option<Vec<u8>> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).ok()?;
    let mut payload = vec![0u8; u32::from_be_bytes(header) as usize];
    reader.read_exact(&mut payload).ok()?;
    Some(payload)
}

struct Server {
    root: PathBuf,
    child: Child,
}
impl Server {
    /// A server whose state holds `NOTIFICATIONS` notifications, and a user
    /// configuration with `PROJECTS` projects.
    fn start() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "kelpmux-slow-link-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let state = root.join("state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let statuses = ["turn_finished", "input_needed", "failed", "exited"];
        let events: Vec<Value> = (0..NOTIFICATIONS)
            .map(|i| {
                json!({
                    "origin": {"run": "5c0ffee0-1234-4a6b-9c2d-0123456789ab", "pid": 40000 + i},
                    "id": i + 1,
                    "pane": 1 + i % 8,
                    "title": format!("claude · kelp/mux · fix the slow-link patch encoder ({i})"),
                    "status": statuses[i % statuses.len()],
                    "at": now - 600 * (NOTIFICATIONS - i) as u64,
                    "read": i + 8 < NOTIFICATIONS,
                    "workspace": "slow-link",
                })
            })
            .collect();
        let activity = state.join("activity.json");
        fs::write(
            &activity,
            serde_json::to_vec(&json!({
                "initialized": true,
                "next_id": NOTIFICATIONS + 1,
                "events": events,
                "seen": {},
            }))
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&activity, fs::Permissions::from_mode(0o600)).unwrap();
        let config = root.join("xdg-config/kelpmux");
        fs::create_dir_all(&config).unwrap();
        let mut toml = String::new();
        for i in 0..PROJECTS {
            let folder = root.join(format!("projects/project-{i}"));
            fs::create_dir_all(&folder).unwrap();
            toml.push_str(&format!(
                "[[project]]\nid = \"p{i}\"\nname = \"Project {i}\"\nfolder = \"~/projects/project-{i}\"\n\n"
            ));
        }
        fs::write(config.join("config.toml"), toml).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_kelpmux"))
            .args(["server", "--state-dir"])
            .arg(&state)
            .arg("--socket")
            .arg(state.join("control.sock"))
            .args(["--shell", "/bin/sh", "--cwd"])
            .arg(&root)
            .env("HOME", &root)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("PS1", "$ ")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut server = Self { root, child };
        let deadline = Instant::now() + Duration::from_secs(5);
        while UnixStream::connect(server.socket()).is_err() {
            assert!(server.child.try_wait().unwrap().is_none(), "server exited");
            assert!(Instant::now() < deadline, "server did not start");
            thread::sleep(Duration::from_millis(10));
        }
        server
    }
    fn socket(&self) -> PathBuf {
        self.root.join("state/control.sock")
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        if let Ok(mut socket) = UnixStream::connect(self.socket()) {
            for record in [
                json!({"Stream": {"type": "hello", "version": 1}}),
                json!({"Stream": {"type": "shutdown", "request": "slow-link-cleanup"}}),
            ] {
                let _ = socket.write_all(&frame(&serde_json::to_vec(&record).unwrap()));
            }
        }
        let until = Instant::now() + Duration::from_secs(3);
        while self.child.try_wait().unwrap().is_none() {
            if Instant::now() > until {
                let _ = self.child.kill();
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The unmeasured stream client that creates panes, owns their leases and
/// types into them.
struct Driver {
    socket: UnixStream,
    events: mpsc::Receiver<Value>,
    next: u64,
}
impl Driver {
    fn connect(server: &Server) -> Self {
        let socket = UnixStream::connect(server.socket()).unwrap();
        let mut reader = socket.try_clone().unwrap();
        let (sender, events) = mpsc::channel();
        thread::spawn(move || {
            while let Some(payload) = read_frame(&mut reader) {
                let Ok(value) = serde_json::from_slice::<Value>(&payload) else {
                    return;
                };
                // Updates only drain the connection.
                if value["Stream"]["type"] != "update" && sender.send(value).is_err() {
                    return;
                }
            }
        });
        let mut driver = Self {
            socket,
            events,
            next: 0,
        };
        driver.send(json!({"type": "hello", "version": 1}));
        driver.expect(|v| v["Stream"]["type"] == "welcome");
        driver
    }
    fn send(&mut self, request: Value) {
        let bytes = serde_json::to_vec(&json!({ "Stream": request })).unwrap();
        self.socket.write_all(&frame(&bytes)).unwrap();
    }
    fn expect(&self, matches: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let value = self.events.recv_timeout(left).expect("driver event");
            if matches(&value) {
                return value;
            }
        }
    }
    /// A new shell pane, leased at `cols` × `rows`.
    fn spawn(&mut self, cols: u16, rows: u16) -> u64 {
        self.next += 1;
        let request = format!("slow-link-{}", self.next);
        self.send(json!({"type": "spawn", "request": request, "argv": []}));
        let pane = self.expect(|v| v["Stream"]["request"] == request.as_str())["Stream"]["pane"]
            .as_u64()
            .expect("spawned pane");
        self.send(json!({"type": "claim", "pane": pane, "takeover": true}));
        self.send(json!({"type": "resize", "pane": pane, "cols": cols, "rows": rows}));
        pane
    }
    fn input(&mut self, pane: u64, text: &str) {
        self.send(json!({"type": "input", "pane": pane, "bytes": text.as_bytes()}));
    }
}

/// How a measured client negotiates, and the link it is on.
#[derive(Clone, Copy)]
struct Mode {
    name: &'static str,
    /// The slow-link features its client core opts in to.
    features: kelpclient::Features,
    /// The simulated link, if any (otherwise records arrive at once).
    link: Option<Link>,
}
/// What browsers negotiate before #157.
const BEFORE: Mode = Mode {
    name: "before",
    features: kelpclient::Features::NONE,
    link: None,
};
const DELTA: Mode = Mode {
    name: "delta",
    features: kelpclient::Features {
        update_delta: true,
        ..kelpclient::Features::NONE
    },
    link: None,
};
const EDITS: Mode = Mode {
    name: "edits",
    features: kelpclient::Features {
        screen_edits: true,
        ..kelpclient::Features::NONE
    },
    link: None,
};
const ACKS: Mode = Mode {
    name: "acks",
    features: kelpclient::Features {
        update_acks: true,
        ..kelpclient::Features::NONE
    },
    link: None,
};
const ALL: Mode = Mode {
    name: "all",
    features: kelpclient::Features {
        update_delta: true,
        screen_edits: true,
        update_acks: true,
    },
    link: None,
};

/// A simulated link between the bridge and the browser: OpenSSH reads the
/// bridge's output into its channel while fewer than `WINDOW` bytes of
/// channel data (before compression) are on their way (OpenSSH's default
/// channel window), the link carries `RATE` bytes a second (of zlib output
/// with `Compression=yes`), then `LATENCY` passes; the browser's requests
/// take `LATENCY` to reach the bridge.
#[derive(Clone, Copy)]
struct Link {
    /// `Compression=yes`: the link carries the zlib bytes.
    compressed: bool,
}
/// 512 kbit/s.
const RATE: f64 = 64.0 * 1024.0;
/// One way.
const LATENCY: Duration = Duration::from_millis(100);
const WINDOW: usize = 2 * 1024 * 1024;

/// What one client received (and sent), cumulatively.
#[derive(Clone, Copy, Default, Debug)]
struct Tally {
    /// Records the bridge wrote, and their bytes with the frame header.
    records: u64,
    bytes: u64,
    /// Of those, `update` events and binary screen records.
    updates: u64,
    update_bytes: u64,
    screen_bytes: u64,
    /// `Web` replies.
    web_bytes: u64,
    /// The same bytes through one zlib stream (level 6, partial flush after
    /// each record), as `Compression=yes` sends them.
    zlib: u64,
    /// What the client sent the bridge.
    sent_records: u64,
    sent_bytes: u64,
}
impl std::ops::Sub for Tally {
    type Output = Tally;
    fn sub(self, o: Tally) -> Tally {
        Tally {
            records: self.records - o.records,
            bytes: self.bytes - o.bytes,
            updates: self.updates - o.updates,
            update_bytes: self.update_bytes - o.update_bytes,
            screen_bytes: self.screen_bytes - o.screen_bytes,
            web_bytes: self.web_bytes - o.web_bytes,
            zlib: self.zlib - o.zlib,
            sent_records: self.sent_records - o.sent_records,
            sent_bytes: self.sent_bytes - o.sent_bytes,
        }
    }
}

struct Shared {
    core: kelpclient::Client,
    tally: Tally,
    error: Option<String>,
    welcomed: bool,
    web: BTreeMap<u64, Value>,
    /// The last update's metadata (but its vitals), as the core returned it.
    metadata: Value,
}

/// Where the browser's requests go: straight to the bridge, or over the
/// simulated link's uplink.
#[derive(Clone)]
enum Uplink {
    Direct(Arc<Mutex<ChildStdin>>),
    Delayed(mpsc::Sender<(Instant, Vec<u8>)>),
}
fn write_to(uplink: &Uplink, shared: &Mutex<Shared>, value: &Value) {
    let framed = frame(&serde_json::to_vec(value).unwrap());
    {
        let mut shared = shared.lock().unwrap();
        shared.tally.sent_records += 1;
        shared.tally.sent_bytes += framed.len() as u64;
    }
    match uplink {
        Uplink::Direct(input) => {
            let _ = input.lock().unwrap().write_all(&framed);
        }
        Uplink::Delayed(sender) => {
            let _ = sender.send((Instant::now() + LATENCY, framed));
        }
    }
}
fn sleep_until(at: Instant) {
    let now = Instant::now();
    if at > now {
        thread::sleep(at - now);
    }
}

/// What the browser does with one record: `Web` replies go to their
/// caller; everything else goes through the client core, whose requests
/// (opt-ins, update acknowledgements) go back first, as the line
/// `connection.ts` runs after each decode sends them, then on Welcome the
/// opt-ins `connection.ts` sends itself and the shared worker's
/// subscription. `false` once the core rejected a record.
fn deliver(shared: &Mutex<Shared>, uplink: &Uplink, framed: &[u8], subscribed: &[u64]) -> bool {
    let payload = &framed[4..];
    let mut guard = shared.lock().unwrap();
    if !kelpclient_protocol::screens::is_binary_record(payload) {
        let value: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
        if let Some(id) = value["Web"]["id"].as_u64() {
            guard.web.insert(id, value["Web"].clone());
            return true;
        }
    }
    let events = match guard.core.receive(framed) {
        Ok(events) => events,
        Err(error) => {
            guard.error = Some(error);
            return false;
        }
    };
    let mut requests = guard.core.take_outgoing();
    for event in events {
        let event = &event["Stream"];
        if event["type"] == "update" {
            guard.metadata = json!({
                "panes": event["panes"],
                "leases": event["leases"],
                "notifications": event["notifications"],
                "sessions": event["sessions"],
                "host": event["host"],
            });
        }
        if event["type"] != "welcome" {
            continue;
        }
        guard.welcomed = true;
        let listed = |name: &str| {
            event["capabilities"]
                .as_array()
                .is_some_and(|all| all.iter().any(|c| c == name))
        };
        if listed("clipboard-write") {
            requests.push(json!({"Stream": {"type": "clipboard", "enabled": true}}));
        }
        if listed("binary-screens") {
            requests.push(json!({"Stream": {"type": "binary_screens", "enabled": true}}));
        }
        requests.push(json!({"Stream": {"type": "subscribe", "panes": subscribed}}));
    }
    drop(guard);
    for request in requests {
        write_to(uplink, shared, &request);
    }
    true
}

/// A browser on its own `kelpmux web-bridge`.
struct Observer {
    mode: Mode,
    child: Child,
    uplink: Uplink,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    next_web: u64,
}
impl Observer {
    fn start(server: &Server, mode: Mode, panes: &[u64]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kelpmux"))
            .current_dir(&server.root)
            .env("KELPSERVER_BINARY", env!("CARGO_BIN_EXE_kelpmux"))
            .env("SHELL", "/bin/sh")
            .env("XDG_CONFIG_HOME", server.root.join("xdg-config"))
            .env("XDG_STATE_HOME", server.root.join("xdg-state"))
            .env("HOME", &server.root)
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .arg("web-bridge")
            .arg("--socket")
            .arg(server.socket())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let mut output = child.stdout.take().unwrap();
        let shared = Arc::new(Mutex::new(Shared {
            core: kelpclient::Client::with_features(mode.features),
            tally: Tally::default(),
            error: None,
            welcomed: false,
            web: BTreeMap::new(),
            metadata: Value::Null,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let uplink = match mode.link {
            None => Uplink::Direct(input),
            Some(_) => {
                let (sender, receiver) = mpsc::channel::<(Instant, Vec<u8>)>();
                thread::spawn(move || {
                    for (at, bytes) in receiver {
                        sleep_until(at);
                        if input.lock().unwrap().write_all(&bytes).is_err() {
                            return;
                        }
                    }
                });
                Uplink::Delayed(sender)
            }
        };
        // With a link: OpenSSH's channel (bytes read from the bridge, not
        // yet carried), then the link, then the propagation delay.
        let link = mode.link.map(|link| {
            let queued = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let (channel, carried) = mpsc::channel::<(usize, Vec<u8>)>();
            let (arriving, arrivals) = mpsc::channel::<(Instant, Vec<u8>)>();
            let draining = queued.clone();
            thread::spawn(move || {
                let mut free = Instant::now();
                for (size, framed) in carried {
                    free = free.max(Instant::now()) + Duration::from_secs_f64(size as f64 / RATE);
                    sleep_until(free);
                    draining.fetch_sub(framed.len(), Ordering::SeqCst);
                    if arriving.send((free + LATENCY, framed)).is_err() {
                        return;
                    }
                }
            });
            let (shared, uplink, subscribed) = (shared.clone(), uplink.clone(), panes.to_vec());
            thread::spawn(move || {
                for (at, framed) in arrivals {
                    sleep_until(at);
                    if !deliver(&shared, &uplink, &framed, &subscribed) {
                        return;
                    }
                }
            });
            (link, queued, channel)
        });
        let (thread_uplink, thread_shared, subscribed) =
            (uplink.clone(), shared.clone(), panes.to_vec());
        thread::spawn(move || {
            let mut zlib = flate2::Compress::new(flate2::Compression::new(6), true);
            let mut compressed = Vec::new();
            while let Some(payload) = read_frame(&mut output) {
                let framed = frame(&payload);
                compressed.clear();
                compressed.reserve(framed.len() * 2 + 64);
                let before = zlib.total_out();
                let mut consumed = 0;
                while consumed < framed.len() {
                    let start = zlib.total_in();
                    zlib.compress_vec(
                        &framed[consumed..],
                        &mut compressed,
                        flate2::FlushCompress::Partial,
                    )
                    .unwrap();
                    consumed += (zlib.total_in() - start) as usize;
                    compressed.reserve(framed.len() + 64);
                }
                let zipped = (zlib.total_out() - before) as usize;
                {
                    let mut shared = thread_shared.lock().unwrap();
                    let tally = &mut shared.tally;
                    tally.records += 1;
                    tally.bytes += framed.len() as u64;
                    tally.zlib += zipped as u64;
                    if kelpclient_protocol::screens::is_binary_record(&payload) {
                        tally.screen_bytes += framed.len() as u64;
                    } else {
                        let value: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                        if value["Stream"]["type"] == "update" {
                            tally.updates += 1;
                            tally.update_bytes += framed.len() as u64;
                        } else if value.get("Web").is_some() {
                            tally.web_bytes += framed.len() as u64;
                        }
                    }
                }
                match &link {
                    None => {
                        if !deliver(&thread_shared, &thread_uplink, &framed, &subscribed) {
                            return;
                        }
                    }
                    Some((link, queued, channel)) => {
                        // OpenSSH stops reading at a full window.
                        while queued.load(Ordering::SeqCst) > WINDOW {
                            thread::sleep(Duration::from_millis(1));
                        }
                        let size = if link.compressed {
                            zipped
                        } else {
                            framed.len()
                        };
                        queued.fetch_add(framed.len(), Ordering::SeqCst);
                        if channel.send((size, framed)).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        let observer = Self {
            mode,
            child,
            uplink,
            shared,
            stop,
            next_web: 0,
        };
        observer.write(&json!({"Stream": {"type": "hello", "version": 1}}));
        observer
    }
    fn write(&self, value: &Value) {
        write_to(&self.uplink, &self.shared, value);
    }
    fn tally(&self) -> Tally {
        let shared = self.shared.lock().unwrap();
        if let Some(error) = &shared.error {
            panic!("{}: client core rejected a record: {error}", self.mode.name);
        }
        shared.tally
    }
    /// The pane's screen as this client's core holds it.
    fn screen(&self, pane: u64) -> Option<kelpclient::types::Screen> {
        let shared = self.shared.lock().unwrap();
        shared.core.screens.get(&pane).map(|s| s.screen.clone())
    }
    /// The last update's metadata as this client's core returned it.
    fn metadata(&self) -> Value {
        self.shared.lock().unwrap().metadata.clone()
    }
    fn web(&mut self, method: &str, params: Value) -> Value {
        self.next_web += 1;
        let id = self.next_web;
        self.write(&json!({"Web": {"id": id, "method": method, "params": params}}));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(reply) = self.shared.lock().unwrap().web.remove(&id) {
                return reply;
            }
            assert!(Instant::now() < deadline, "no reply to {method}");
            thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for Observer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The server's own view of `panes`, from a fresh JSON stream connection.
fn truth(server: &Server, panes: &[u64]) -> BTreeMap<u64, kelpclient::types::Screen> {
    let mut socket = UnixStream::connect(server.socket()).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut core = kelpclient::Client::default();
    for request in [
        json!({"type": "hello", "version": 1}),
        json!({"type": "subscribe", "panes": panes}),
    ] {
        let bytes = serde_json::to_vec(&json!({ "Stream": request })).unwrap();
        socket.write_all(&frame(&bytes)).unwrap();
    }
    loop {
        let payload = read_frame(&mut socket).expect("truth record");
        core.receive(&frame(&payload)).unwrap();
        if panes.iter().all(|pane| core.screens.contains_key(pane)) {
            return panes
                .iter()
                .map(|pane| (*pane, core.screens[pane].screen.clone()))
                .collect();
        }
    }
}

fn text(screen: &kelpclient::types::Screen) -> String {
    screen
        .cells
        .chunks(usize::from(screen.cols))
        .map(|row| {
            row.iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One scenario: a server, its panes, a driver and one observer per mode.
struct Bench {
    server: Server,
    driver: Driver,
    observers: Vec<Observer>,
    panes: Vec<u64>,
}
impl Bench {
    /// `PANES` shells, of which the first `shown` (leased at `cols` ×
    /// `rows`) are subscribed by every observer.
    fn new(modes: &[Mode], shown: usize, cols: u16, rows: u16) -> Self {
        let server = Server::start();
        let mut driver = Driver::connect(&server);
        let all: Vec<u64> = (0..PANES).map(|_| driver.spawn(cols, rows)).collect();
        let panes = all[..shown].to_vec();
        let observers = modes
            .iter()
            .map(|mode| Observer::start(&server, *mode, &panes))
            .collect();
        let bench = Self {
            server,
            driver,
            observers,
            panes,
        };
        // Every shell shows its prompt, every observer its screens.
        bench.wait("the prompts", Duration::from_secs(10), |screen| {
            let text = text(screen);
            text.contains('$') || text.contains('#')
        });
        thread::sleep(Duration::from_millis(400));
        bench
    }
    /// Waits until every observer shows `done` on every shown pane.
    fn wait(&self, what: &str, limit: Duration, done: impl Fn(&kelpclient::types::Screen) -> bool) {
        let deadline = Instant::now() + limit;
        loop {
            let ready = self.observers.iter().all(|observer| {
                observer.tally();
                self.panes
                    .iter()
                    .all(|pane| observer.screen(*pane).is_some_and(|s| done(&s)))
            });
            if ready {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn tallies(&self) -> Vec<Tally> {
        self.observers.iter().map(Observer::tally).collect()
    }
    /// Every observer holds exactly the server's screens, and the metadata
    /// (but vitals) of the first observer, whose updates are full.
    fn converged(&self) {
        // A slow link may hold a full OpenSSH window.
        let slow = self
            .observers
            .iter()
            .any(|observer| observer.mode.link.is_some());
        let limit = if slow { 120 } else { 10 };
        let deadline = Instant::now() + Duration::from_secs(limit);
        loop {
            let truth = truth(&self.server, &self.panes);
            let reference = self.observers[0].metadata();
            let lagging: Vec<&str> = self
                .observers
                .iter()
                .filter(|observer| {
                    observer.metadata() != reference
                        || self
                            .panes
                            .iter()
                            .any(|pane| observer.screen(*pane).as_ref() != Some(&truth[pane]))
                })
                .map(|observer| observer.mode.name)
                .collect();
            if lagging.is_empty() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "screens or metadata differ from the server's: {lagging:?}"
            );
            thread::sleep(Duration::from_millis(100));
        }
    }
    /// Measures `run`: each observer's traffic while it runs, then until
    /// every screen matches the server's.
    fn measure(&mut self, run: impl FnOnce(&mut Self)) -> Vec<Tally> {
        let start = self.tallies();
        run(self);
        self.converged();
        self.tallies()
            .into_iter()
            .zip(start)
            .map(|(end, start)| end - start)
            .collect()
    }
}

fn report(title: &str, modes: &[Mode], tallies: &[Tally], scale: u64) {
    let mut out = format!("\n{title}\n");
    out.push_str(&format!(
        "{:<10} {:>8} {:>10} {:>8} {:>10} {:>10} {:>9} {:>10} {:>8} {:>9}\n",
        "mode",
        "records",
        "bytes",
        "updates",
        "upd json",
        "screens",
        "web",
        "zlib",
        "sent rec",
        "sent B"
    ));
    for (mode, t) in modes.iter().zip(tallies) {
        out.push_str(&format!(
            "{:<10} {:>8} {:>10} {:>8} {:>10} {:>10} {:>9} {:>10} {:>8} {:>9}\n",
            mode.name,
            t.records * scale,
            t.bytes * scale,
            t.updates * scale,
            t.update_bytes * scale,
            t.screen_bytes * scale,
            t.web_bytes * scale,
            t.zlib * scale,
            t.sent_records * scale,
            t.sent_bytes * scale,
        ));
    }
    println!("{out}");
}

const MODES: &[Mode] = &[BEFORE, DELTA, EDITS, ACKS, ALL];

#[test]
fn typing_at_a_prompt() {
    let mut bench = Bench::new(MODES, 1, 120, 40);
    let pane = bench.panes[0];
    let line = "echo the quick brown fox jumps over";
    let tallies = bench.measure(|bench| {
        for ch in line.chars() {
            bench.driver.input(pane, &ch.to_string());
            thread::sleep(Duration::from_millis(80));
        }
        bench.wait("the typed line", Duration::from_secs(10), |screen| {
            text(screen).contains(line)
        });
        thread::sleep(Duration::from_millis(300));
    });
    report(
        &format!("typing {} keystrokes at a prompt (120 × 40)", line.len()),
        MODES,
        &tallies,
        1,
    );
}

#[test]
fn an_agent_streaming_output() {
    let mut bench = Bench::new(MODES, 1, 120, 40);
    let pane = bench.panes[0];
    let tallies = bench.measure(|bench| {
        bench.driver.input(
            pane,
            "i=0; while [ $i -lt 300 ]; do echo \"agent  step $i: reading src/native/module_$i.rs and summarising what changed in it\"; i=$((i+1)); sleep 0.01; done; echo STREAM-$((1+1))-DONE\n",
        );
        bench.wait("the end of the output", Duration::from_secs(30), |screen| {
            text(screen).contains("STREAM-2-DONE")
        });
        thread::sleep(Duration::from_millis(300));
    });
    report(
        "an agent streaming 300 lines (120 × 40)",
        MODES,
        &tallies,
        1,
    );
}

#[test]
fn a_full_screen_redraw() {
    let mut bench = Bench::new(MODES, 1, 120, 40);
    let pane = bench.panes[0];
    let tallies = bench.measure(|bench| {
        bench.driver.input(
            pane,
            "printf '\\033[?1049h'; n=0; while [ $n -lt 30 ]; do printf '\\033[H'; r=0; while [ $r -lt 38 ]; do printf '%5d agent  %3d.%d %%  %7d KiB  S  0:%02d.%02d  /usr/bin/python3 -m worker --queue jobs-%d\\033[K\\n' $((r*37+1)) $(((n*7+r*13)%100)) $((n%10)) $((r*4096+n*17)) $((n%60)) $(((n*3+r)%100)) $r; r=$((r+1)); done; printf 'frame %d\\033[K' $n; n=$((n+1)); sleep 0.1; done; printf '\\033[?1049l'; echo REDRAW-$((1+1))-DONE\n",
        );
        bench.wait("the end of the redraws", Duration::from_secs(30), |screen| {
            text(screen).contains("REDRAW-2-DONE")
        });
        thread::sleep(Duration::from_millis(300));
    });
    report(
        "a full-screen program repainting 30 frames (120 × 40)",
        MODES,
        &tallies,
        1,
    );
}

#[test]
fn a_grid_of_four_terminals() {
    let mut bench = Bench::new(MODES, 4, 90, 25);
    let panes = bench.panes.clone();
    let tallies = bench.measure(|bench| {
        let scripts = [
            "i=0; while [ $i -lt 20 ]; do echo \"build: compiling crate_$i v0.$i.0 (/home/me/src/crate_$i)\"; i=$((i+1)); sleep 0.2; done; echo GRID-$((1+1))-DONE\n",
            "i=0; while [ $i -lt 80 ]; do echo \"agent  step $i: editing src/lib.rs line $((i*7))\"; i=$((i+1)); sleep 0.05; done; echo GRID-$((1+1))-DONE\n",
            "i=0; while [ $i -lt 16 ]; do printf '\\r%s %d' \"$(date +%H:%M:%S)\" $i; i=$((i+1)); sleep 0.25; done; echo; echo GRID-$((1+1))-DONE\n",
            "echo GRID-$((1+1))-DONE\n",
        ];
        for (pane, script) in panes.iter().zip(scripts) {
            bench.driver.input(*pane, script);
        }
        bench.wait("every terminal's end", Duration::from_secs(30), |screen| {
            text(screen).contains("GRID-2-DONE")
        });
        thread::sleep(Duration::from_millis(300));
    });
    report(
        "a grid of four terminals, three of them busy for about 4 s (90 × 25 each)",
        MODES,
        &tallies,
        1,
    );
}

/// An idle session: the stream's own traffic over `IDLE` (scaled to one
/// minute), then the web client's polling of one minute (every 5 s:
/// `config`, `projects` and `environment_panes`; once a minute: `git` for
/// every project but the shown one).
#[test]
fn an_idle_minute() {
    const IDLE: u64 = 10;
    let mut bench = Bench::new(MODES, 1, 120, 40);
    let stream = bench.measure(|_| thread::sleep(Duration::from_secs(IDLE)));
    report(
        &format!(
            "idle stream for 60 s (measured over {IDLE} s, × {})",
            60 / IDLE
        ),
        MODES,
        &stream,
        60 / IDLE,
    );
    let start = bench.tallies();
    for observer in &mut bench.observers {
        for _ in 0..12 {
            for method in ["config", "projects", "environment_panes"] {
                let reply = observer.web(method, json!({}));
                assert!(reply.get("result").is_some(), "{method}: {reply}");
            }
        }
        for i in 1..PROJECTS {
            observer.web("git", json!({"project": format!("p{i}"), "files": false}));
        }
    }
    let polls: Vec<Tally> = bench
        .tallies()
        .into_iter()
        .zip(start)
        .map(|(end, start)| end - start)
        .collect();
    report("idle polling for 60 s", MODES, &polls, 1);
}

/// The simulated 512 kbit/s link: the browser before #157 (no compression,
/// no opt-ins), with `Compression=yes` only, with the smaller updates, with
/// everything (acknowledgements too), and with everything but compression
/// (what compression adds on top).
const SLOW: &[Mode] = &[
    Mode {
        link: Some(Link { compressed: false }),
        ..BEFORE
    },
    Mode {
        name: "zlib",
        link: Some(Link { compressed: true }),
        ..BEFORE
    },
    Mode {
        name: "zlib+d+e",
        features: kelpclient::Features {
            update_delta: true,
            screen_edits: true,
            update_acks: false,
        },
        link: Some(Link { compressed: true }),
    },
    Mode {
        name: "zlib+all",
        link: Some(Link { compressed: true }),
        ..ALL
    },
    Mode {
        link: Some(Link { compressed: false }),
        ..ALL
    },
];

/// Echo latency on the simulated link while two other shown terminals
/// repaint more than the link carries: a keystroke every 300 ms into a
/// third terminal, timed until each browser shows it, and how long after
/// the repainting programs end each browser shows their end.
#[test]
#[ignore = "a measurement of about a minute: cargo test --test slow_link -- --ignored --nocapture"]
fn typing_while_other_terminals_repaint_over_a_slow_link() {
    const KEYS: &str = "abcdefghijklmn";
    let mut bench = Bench::new(SLOW, 3, 200, 50);
    let (busy, typed) = (bench.panes[..2].to_vec(), bench.panes[2]);
    bench.driver.input(typed, ": TYPED:");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !bench.observers.iter().all(|observer| {
        observer
            .screen(typed)
            .is_some_and(|screen| text(&screen).contains("TYPED:"))
    }) {
        assert!(Instant::now() < deadline, "the typing prompt");
        thread::sleep(Duration::from_millis(20));
    }
    let mut latencies: Vec<Vec<Option<Duration>>> = vec![vec![None; KEYS.len()]; SLOW.len()];
    let mut catch_up: Vec<Option<Duration>> = vec![None; SLOW.len()];
    let tallies = bench.measure(|bench| {
        // Screenfuls of fresh random text (48 rows of 200 printable
        // characters, 9.6 KB, about 8 KB compressed) as often as the shell
        // manages, for about 6 s.
        for pane in &busy {
            bench.driver.input(
                *pane,
                concat!(
                    r#"printf '\033[?1049h'; end=$(($(date +%s) + 6)); while [ $(date +%s) -lt $end ]; do printf '\033[H'; tr -dc '!-~' < /dev/urandom | head -c 9600 | fold -w 200; done; printf '\033[?1049l'; echo BUSY-$((1+1))-DONE"#,
                    "\n"
                ),
            );
        }
        let finished = |screen: &kelpclient::types::Screen| text(screen).contains("BUSY-2-DONE");
        thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        let mut sent: Vec<Instant> = Vec::new();
        let mut ended: Option<Instant> = None;
        let mut checked = started;
        let deadline = started + Duration::from_secs(150);
        loop {
            let now = Instant::now();
            if sent.len() < KEYS.len()
                && now >= started + Duration::from_millis(300) * sent.len() as u32
            {
                bench.driver.input(typed, &KEYS[sent.len()..=sent.len()]);
                sent.push(now);
            }
            if ended.is_none() && now >= checked + Duration::from_millis(200) {
                checked = now;
                if truth(&bench.server, &busy).values().all(finished) {
                    ended = Some(now);
                }
            }
            for ((observer, seen), done) in bench
                .observers
                .iter()
                .zip(latencies.iter_mut())
                .zip(catch_up.iter_mut())
            {
                if let (Some(ended), None) = (ended, *done)
                    && busy
                        .iter()
                        .all(|pane| observer.screen(*pane).is_some_and(|s| finished(&s)))
                {
                    *done = Some(now.saturating_duration_since(ended));
                }
                let Some(screen) = observer.screen(typed) else {
                    continue;
                };
                let shown = text(&screen);
                for (key, at) in sent.iter().enumerate() {
                    if seen[key].is_none() && shown.contains(&format!("TYPED:{}", &KEYS[..=key]))
                    {
                        seen[key] = Some(now - *at);
                    }
                }
            }
            if sent.len() == KEYS.len()
                && latencies.iter().flatten().all(Option::is_some)
                && catch_up.iter().all(Option::is_some)
            {
                break;
            }
            assert!(now < deadline, "the browsers did not catch up");
            thread::sleep(Duration::from_millis(5));
        }
    });
    report(
        "typing while two other terminals repaint (200 × 50 each), on a simulated 512 kbit/s link (100 ms each way)",
        SLOW,
        &tallies,
        1,
    );
    let mut out = format!(
        "{:<10} {:>10} {:>10} {:>10}\n",
        "mode", "echo p50", "echo max", "catch-up"
    );
    for ((mode, seen), done) in SLOW.iter().zip(&latencies).zip(&catch_up) {
        let mut times: Vec<u128> = seen.iter().flatten().map(Duration::as_millis).collect();
        times.sort_unstable();
        out.push_str(&format!(
            "{:<10} {:>7} ms {:>7} ms {:>7} ms\n",
            mode.name,
            times[times.len() / 2],
            times[times.len() - 1],
            done.map_or(0, |d| d.as_millis()),
        ));
    }
    println!("{out}");
}

/// `update-delta` round trip across both implementations: the server's
/// `delta` of random metadata changes, serialized as the bridge sends it,
/// expands in the browser's client core (JSON) and in the server's
/// `expand` (Rust) to exactly the full update.
#[test]
fn update_deltas_expand_identically_in_both_implementations() {
    use kelpserver::native::stream::{self, Lease, PaneSession, Update};
    let mut seed = 0x5eed_0157_u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below.max(1)
    };
    let notification = |id: u64, read: bool| -> kelpserver::native::protocol::Notification {
        serde_json::from_value(json!({
            "id": id, "pane": 1 + id % 3, "title": format!("agent {id} finished"),
            "status": "idle", "at": 1_700_000_000 + id, "read": read, "workspace": "w"
        }))
        .unwrap()
    };
    let session = |pane: u64, title: u64| PaneSession {
        pane,
        created_at: 1_700_000_000,
        launch_cwd: "/srv".into(),
        shell: "/bin/sh".into(),
        argv: Vec::new(),
        startup: None,
        terminal_title: Some(format!("title {title}")),
        unused_shell: title.is_multiple_of(2),
        spawned_by: title.is_multiple_of(3).then_some(3),
    };
    let welcome = json!({"Stream": {"type": "welcome", "version": 1, "client": 3, "epoch": "e",
        "capabilities": ["update-delta"]}});
    let mut core = kelpclient::Client::default();
    core.receive(&frame(&serde_json::to_vec(&welcome).unwrap()))
        .unwrap();
    assert_eq!(
        core.take_outgoing(),
        vec![json!({"Stream": {"type": "update_delta", "enabled": true}})]
    );
    let mut previous: Option<Update> = None;
    let mut partial = 0;
    for round in 0..400 {
        let mut next = previous.clone().unwrap_or(Update {
            epoch: "e".into(),
            subscribed: Vec::new(),
            snapshots: Vec::new(),
            patches: Vec::new(),
            panes: Vec::new(),
            leases: Vec::new(),
            notifications: Vec::new(),
            vitals: Default::default(),
            sessions: Vec::new(),
            host: None,
            binary_screens: false,
            delta: None,
            sequence: None,
        });
        // Panes open, close and change.
        for _ in 0..random(3) {
            match random(4) {
                0 => {
                    let id = next.panes.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                    next.panes.push(kelpclient::types::PaneInfo {
                        id,
                        title: format!("pane {id}"),
                        ..Default::default()
                    });
                    next.sessions.push(session(id, round));
                }
                1 if !next.panes.is_empty() => {
                    let at = random(next.panes.len() as u64) as usize;
                    let id = next.panes.remove(at).id;
                    next.sessions.retain(|s| s.pane != id);
                    next.leases.retain(|l| l.pane != id);
                }
                2 if !next.panes.is_empty() => {
                    let at = random(next.panes.len() as u64) as usize;
                    next.panes[at].title = format!("changed {round}");
                    next.panes[at].last_activity = round;
                    let id = next.panes[at].id;
                    if let Some(s) = next.sessions.iter_mut().find(|s| s.pane == id) {
                        *s = session(id, round);
                    }
                }
                _ if !next.panes.is_empty() => {
                    let pane = next.panes[random(next.panes.len() as u64) as usize].id;
                    next.leases.retain(|l| l.pane != pane);
                    if random(2) == 0 {
                        next.leases.push(Lease { pane, owner: 3 });
                    }
                }
                _ => {}
            }
        }
        // Notifications arrive (the latest 128 are kept) and are read.
        for _ in 0..random(3) {
            let id = next.notifications.iter().map(|n| n.id).max().unwrap_or(0) + 1;
            next.notifications.push(notification(id, false));
            if next.notifications.len() > 128 {
                next.notifications.remove(0);
            }
        }
        if random(5) == 0 && !next.notifications.is_empty() {
            let at = random(next.notifications.len() as u64) as usize;
            next.notifications[at].read = true;
        }
        if random(8) == 0 {
            for n in &mut next.notifications {
                n.read = true;
            }
        }
        if random(2) == 0 {
            next.vitals.cpu = Some(random(100) as u8);
        }
        // The first update is full; later ones are deltas.
        let wire = match &previous {
            Some(previous) => stream::delta(previous, &next),
            None => next.clone(),
        };
        if wire
            .delta
            .as_ref()
            .is_some_and(|d| d.panes.is_some() || d.notifications.is_some())
        {
            partial += 1;
        }
        let event = kelpserver::native::protocol::ServerMessage::Stream(stream::Event::Update(
            wire.clone(),
        ));
        let bytes = serde_json::to_vec(&event).unwrap();
        // As the bridge relays it: deserialized and serialized again.
        let relayed: kelpserver::native::protocol::ServerMessage =
            serde_json::from_slice(&bytes).unwrap();
        let relayed = serde_json::to_vec(&relayed).unwrap();
        assert_eq!(
            relayed, bytes,
            "round {round}: the bridge changes the update"
        );
        let events = core.receive(&frame(&bytes)).unwrap();
        assert_eq!(events.len(), 1);
        let full = serde_json::to_value(kelpserver::native::protocol::ServerMessage::Stream(
            stream::Event::Update(next.clone()),
        ))
        .unwrap();
        assert_eq!(
            events[0], full,
            "round {round}: the client core's expansion"
        );
        if let Some(previous) = &previous {
            let parsed = match relayed_update(&bytes) {
                Some(update) => update,
                None => panic!("round {round}: not an update"),
            };
            assert_eq!(
                stream::expand(previous, &parsed).unwrap(),
                next,
                "round {round}"
            );
        }
        previous = Some(next);
    }
    assert!(partial > 100, "only {partial} partial lists");
}
fn relayed_update(bytes: &[u8]) -> Option<kelpserver::native::stream::Update> {
    match serde_json::from_slice(bytes).ok()? {
        kelpserver::native::protocol::ServerMessage::Stream(
            kelpserver::native::stream::Event::Update(update),
        ) => Some(update),
        _ => None,
    }
}
