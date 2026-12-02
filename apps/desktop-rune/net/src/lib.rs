//! The S5 Code server, as the Rune client sees it: one WebSocket speaking Effect-RPC JSON, the
//! shell/config/thread streams folded into plain state, and the commands the UI sends.
//!
//! Rows stay `serde_json::Value` exactly as the server encodes them (see
//! `packages/contracts/src/orchestrationV2.ts`), so the UI reads the same field names the web does;
//! [`State::shell`] and [`ThreadView::model`] give the same rows typed (see [`model`]).
//! Network I/O runs on background threads; the UI thread calls [`Net::drain`] from its poll hook
//! and gets woken through the callback passed to [`Net::connect`].

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// Connection lifecycle, as the UI shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Connecting,
    Open,
    /// Lost or refused; the client keeps retrying with backoff and resubscribes on reconnect.
    Closed(String),
}

/// One subscribed thread: the projection (`ThreadProjection` from `orchestration.subscribeThread`)
/// with every later event already folded in, mirroring
/// `packages/client-runtime/src/state/orchestrationV2Projection.ts`.
#[derive(Clone, Debug, Default)]
pub struct ThreadView {
    pub projection: Value,
    pub synchronized: bool,
    pub sequence: u64,
    /// Bumped on every change to `projection`, so views can cache what they derive from it.
    pub revision: u64,
    /// A bounded snapshot's opaque cursor for the page before its window.
    pub history_cursor: Option<String>,
    pub has_more_history: bool,
    /// [`ThreadView::model`]'s cache, by `revision`.
    #[doc(hidden)]
    pub derived: model::Derived<u64, model::ThreadProjection>,
    /// What the latest revisions changed in the item lists, oldest first (`edits_since`).
    pub edits: Vec<Edit>,
}

/// How a revision changed one of the projection's item lists (`visibleTurnItems`,
/// `turnItems`), so a view can derive again only what moved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Change {
    #[default]
    None,
    /// The row at this index was replaced in place, or added at the end there.
    At(usize),
    /// Rows from this index on may differ, or have moved.
    From(usize),
    /// This many rows were added before the first; the others are unchanged, only moved down.
    Prepend(usize),
}

impl Change {
    /// This change, then `next`, as one.
    pub fn and(self, next: Change) -> Change {
        let first = |c: Change| match c {
            Change::None => usize::MAX,
            Change::At(i) | Change::From(i) => i,
            Change::Prepend(_) => 0,
        };
        match (self, next) {
            (Change::None, c) | (c, Change::None) => c,
            (Change::At(a), Change::At(b)) if a == b => Change::At(a),
            (a, b) => Change::From(first(a).min(first(b))),
        }
    }
}

/// One revision's changes to the projection's item lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    pub revision: u64,
    pub visible: Change,
    pub turn_items: Change,
}

/// How many revisions' edits a view keeps: a view that missed more derives afresh.
const EDITS: usize = 64;

impl ThreadView {
    /// A view its [`Net`] folds, so its typed model can be cached between changes.
    fn live() -> ThreadView {
        ThreadView { derived: model::Derived::live(), ..ThreadView::default() }
    }

    /// The projection, typed: built once per revision, then folded along with each event.
    pub fn model(&self) -> Arc<model::ThreadProjection> {
        self.derived.get(self.revision, || model::ThreadProjection::from_value(&self.projection))
    }

    /// Moves to the next revision, recording what it changed.
    fn bump(&mut self, (visible, turn_items): (Change, Change)) {
        self.revision += 1;
        self.edits.push(Edit { revision: self.revision, visible, turn_items });
        if self.edits.len() > EDITS {
            self.edits.remove(0);
        }
    }

    /// The edits since `revision`, oldest first, while the log still reaches back to it.
    pub fn edits_since(&self, revision: u64) -> Option<&[Edit]> {
        if revision == self.revision {
            return Some(&[]);
        }
        let at = self.edits.iter().position(|e| e.revision == revision + 1)?;
        let edits = &self.edits[at..];
        let whole = edits.iter().zip(revision + 1..).all(|(e, r)| e.revision == r) && edits.last().is_some_and(|e| e.revision == self.revision);
        whole.then_some(edits)
    }

    /// Folds an `OrchestrationV2` thread event into the projection.
    pub fn apply(&mut self, event: &Value) {
        let typed = self.derived.advance(&self.revision, self.revision + 1);
        let changed = projection::apply_with(&mut self.projection, event, typed);
        self.bump(changed);
    }
}

/// A thread read through a peer link, kept apart from the owner's direct projection.
#[derive(Default)]
pub struct LinkedThreadView {
    pub thread: ThreadView,
    pub error: Option<Value>,
    pub window: u64,
    snapshot_sequence: u64,
}

#[derive(Clone, Debug)]
pub struct State {
    pub conn: Conn,
    /// `ServerConfig` from the first `subscribeServerConfig` snapshot, kept current by its later
    /// items (`settingsUpdated`, `providerStatuses`, `keybindingsUpdated`, ...).
    pub config: Option<Value>,
    /// `ProjectShell` rows, server order.
    pub projects: Vec<Value>,
    /// Active `ThreadShell` rows (location "active").
    pub threads: Vec<Value>,
    /// Archived `ThreadShell` rows.
    pub archived: Vec<Value>,
    /// True once the shell snapshot has arrived and `synchronized` was seen.
    pub shell_ready: bool,
    /// Last authoritative shell snapshot or row sequence (enrichment does not advance it).
    pub shell_sequence: u64,
    pub older_settled: Option<older_settled::OlderSettled>,
    pub thread_views: HashMap<String, ThreadView>,
    /// `subscribeVcsStatus` state per cwd: the latest merged snapshot.
    pub vcs: HashMap<String, Value>,
    /// Bumps whenever a shell item touches `projects`, `threads` or `archived`.
    pub shell_revision: u64,
    /// Bumps on each `keybindingsUpdated` config event: a reload of the keybindings file.
    pub keybindings_revision: u64,
    /// The trace ID of the failure behind `Conn::Closed`, from the relay or the server's
    /// `traceparent`, so a failure can be reported. Cleared once connected.
    pub conn_trace: Option<String>,
    /// [`State::shell`]'s cache.
    shell_model: model::Derived<ShellKey, model::Shell>,
}

/// The shell revision and each list's buffer and length: any fold or list swap changes it.
type ShellKey = (u64, [(usize, usize); 3]);

impl State {
    /// A state its [`Net`] folds, so typed views of it can be cached between changes.
    fn live() -> State {
        State { shell_model: model::Derived::live(), ..State::default() }
    }

    /// `projects`, `threads` and `archived`, typed and indexed by id.
    pub fn shell(&self) -> Arc<model::Shell> {
        let key = (self.shell_revision, [&self.projects, &self.threads, &self.archived].map(|rows| (rows.as_ptr() as usize, rows.len())));
        self.shell_model.get(key, || model::Shell::new(&self.projects, &self.threads, &self.archived))
    }

    /// The first active thread row with this id, in any environment (`threads.find(id)`).
    pub fn thread_row(&self, id: &str) -> Option<&Value> {
        self.row(&self.threads, id, model::Shell::thread_position)
    }

    /// The first archived thread row with this id.
    pub fn archived_row(&self, id: &str) -> Option<&Value> {
        self.row(&self.archived, id, model::Shell::archived_position)
    }

    /// The first project row with this id, in any environment.
    pub fn project_row(&self, id: &str) -> Option<&Value> {
        self.row(&self.projects, id, model::Shell::project_position)
    }

    /// A row by id through the typed shell's index; a state nothing keeps typed is scanned, which
    /// costs less than typing it for one lookup.
    fn row<'a>(&self, rows: &'a [Value], id: &str, position: fn(&model::Shell, &str) -> Option<usize>) -> Option<&'a Value> {
        if !self.shell_model.is_live() {
            return rows.iter().find(|row| row["id"].as_str().unwrap_or("") == id);
        }
        position(&*self.shell(), id).and_then(|i| rows.get(i))
    }

    /// Drops every typed view, for a caller about to edit the rows directly.
    fn forget_derived(&mut self) {
        self.shell_model.clear();
        for view in self.thread_views.values_mut() {
            view.derived.clear();
        }
    }
}

pub use auth::{Auth, Dpop};

/// A finished one-shot request: `Ok(value)` for `Exit Success`, `Err(cause)` for a failure.
pub type Reply = Result<Value, Value>;

mod auth;
pub mod cloud;
pub mod model;
pub mod older_settled;
mod pairing;
mod projection;
pub use pairing::{fetch_descriptor, resolve_pairing};
pub use url;
mod transport;
mod voice;
pub use voice::VoiceStream;
use serde_json::json;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, Sender},
};
use transport::{Command, Incoming, Route};

enum HttpPayload {
    Json(Value),
    Pcm(std::sync::Arc<[u8]>),
}

pub struct Net {
    state: State,
    tx: Sender<Command>,
    rx: Receiver<Incoming>,
    replies: HashMap<u64, Reply>,
    chunks: HashMap<u64, Vec<Value>>,
    resources: HashMap<Route, Value>,
    resource_events: HashMap<Route, Vec<Value>>,
    base_url: String,
    auth: Auth,
    incoming_tx: Sender<Incoming>,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Threads followed only through [`Net::keep_thread`]; any [`Net::watch_thread`] adopts one.
    kept_only: HashSet<String>,
    linked_threads: HashMap<u64, (Route, LinkedThreadView)>,
    /// Requests awaiting their reply: method and when it was sent (unix ms).
    awaiting: HashMap<u64, (String, i64)>,
    older_settled_requests: HashMap<u64, older_settled::Read>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            conn: Conn::Connecting,
            config: None,
            projects: vec![],
            threads: vec![],
            archived: vec![],
            shell_ready: false,
            shell_sequence: 0,
            older_settled: None,
            thread_views: HashMap::new(),
            vcs: HashMap::new(),
            shell_revision: 0,
            keybindings_revision: 0,
            conn_trace: None,
            shell_model: model::Derived::default(),
        }
    }
}

/// Process-wide, so a reply can be handed between environments' clients without colliding.
/// Web's `MAX_TRACKED_RPC_ACK_REQUESTS`.
const MAX_AWAITING: usize = 256;

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
impl Net {
    pub fn connect(base_url: &str, token: &str, wake: impl Fn() + Send + Sync + 'static) -> Net {
        Self::spawn(base_url, token, true, wake)
    }
    /// A connection that subscribes to nothing and only carries requests, for a server whose
    /// orchestration protocol is older than this client's but whose self-update RPCs still answer.
    pub fn connect_requests_only(base_url: &str, token: &str, wake: impl Fn() + Send + Sync + 'static) -> Net {
        Self::spawn(base_url, token, false, wake)
    }
    /// A connection that authorizes some other way than a bearer token, such as T3 Connect's DPoP.
    pub fn connect_with(base_url: &str, auth: Auth, wake: impl Fn() + Send + Sync + 'static) -> Net {
        Self::spawn_with(base_url, auth, true, wake)
    }
    fn spawn(base_url: &str, token: &str, subscribe_shell: bool, wake: impl Fn() + Send + Sync + 'static) -> Net {
        Self::spawn_with(base_url, Auth::Bearer(token.to_owned()), subscribe_shell, wake)
    }
    fn spawn_with(base_url: &str, auth: Auth, subscribe_shell: bool, wake: impl Fn() + Send + Sync + 'static) -> Net {
        let (tx, commands) = mpsc::channel();
        let (incoming, rx) = mpsc::channel();
        let incoming_tx = incoming.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker_wake = wake.clone();
        let base = base_url.to_owned();
        let worker_auth = auth.clone();
        std::thread::spawn(move || {
            transport::run(base, worker_auth, subscribe_shell, commands, incoming, move || {
                worker_wake()
            })
        });
        Self {
            state: State::live(),
            tx,
            rx,
            replies: HashMap::new(),
            chunks: HashMap::new(),
            resources: HashMap::new(),
            resource_events: HashMap::new(),
            base_url: base_url.to_owned(),
            auth,
            incoming_tx,
            wake,
            kept_only: HashSet::new(),
            linked_threads: HashMap::new(),
            awaiting: HashMap::new(),
            older_settled_requests: HashMap::new(),
        }
    }
    /// A client with no worker, for tests: each request is answered at once that the worker stopped.
    #[doc(hidden)]
    pub fn offline() -> Net {
        let (tx, _) = mpsc::channel();
        let (incoming_tx, rx) = mpsc::channel();
        Self {
            state: State::live(),
            tx,
            rx,
            replies: HashMap::new(),
            chunks: HashMap::new(),
            resources: HashMap::new(),
            resource_events: HashMap::new(),
            base_url: String::new(),
            auth: Auth::Bearer(String::new()),
            incoming_tx,
            wake: Arc::new(|| {}),
            kept_only: HashSet::new(),
            linked_threads: HashMap::new(),
            awaiting: HashMap::new(),
            older_settled_requests: HashMap::new(),
        }
    }
    /// A connection over an in-memory transport that drops what it is sent and never answers,
    /// so client tests can drive the code that subscribes and unsubscribes.
    #[cfg(feature = "test-support")]
    pub fn in_memory(base_url: &str) -> Net {
        let (tx, commands) = mpsc::channel::<Command>();
        let (incoming_tx, rx) = mpsc::channel();
        std::thread::spawn(move || commands.into_iter().for_each(drop));
        Self {
            state: State::live(),
            tx,
            rx,
            replies: HashMap::new(),
            chunks: HashMap::new(),
            resources: HashMap::new(),
            resource_events: HashMap::new(),
            base_url: base_url.to_owned(),
            auth: Auth::Bearer(String::new()),
            incoming_tx,
            wake: Arc::new(|| {}),
            kept_only: HashSet::new(),
            linked_threads: HashMap::new(),
            awaiting: HashMap::new(),
            older_settled_requests: HashMap::new(),
        }
    }
    /// [`Net::in_memory`] that keeps the requests it is sent, so a client test can check what
    /// went out and answer it with [`Net::put_reply`].
    #[cfg(feature = "test-support")]
    pub fn in_memory_sent(base_url: &str) -> (Net, Sent) {
        let (tx, commands) = mpsc::channel::<Command>();
        let mut net = Net::in_memory(base_url);
        net.tx = tx;
        (net, Sent(commands))
    }
    /// Delivers `item` on the `method` subscription as the server would.
    #[cfg(feature = "test-support")]
    pub fn put_resource_item(&mut self, method: &str, payload: Value, item: Value) {
        let _ = self.incoming_tx.send(Incoming::Item(Route::Resource(method.into(), payload.to_string()), item));
        self.drain();
    }
    /// Folds decoded messages without waiting for network I/O.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Incoming::Connection(conn) => {
                    if conn != Conn::Open {
                        self.state.shell_ready = false;
                        for (_, view) in self.linked_threads.values_mut() {
                            view.thread.synchronized = false;
                            view.window += 1;
                        }
                        for v in self.state.thread_views.values_mut() {
                            v.synchronized = false;
                        }
                    }
                    if conn == Conn::Open {
                        self.state.conn_trace = None;
                    }
                    changed |= self.state.conn != conn;
                    self.state.conn = conn;
                }
                Incoming::Trace(trace) => {
                    changed |= self.state.conn_trace != trace;
                    self.state.conn_trace = trace;
                }
                Incoming::Item(route, item) => {
                    if let Route::Resource(method, _) = &route {
                        if method == "workflows.subscribe" && !self.resources.contains_key(&route) {
                            continue;
                        }
                        // Ordered events: terminal output bursts, command output, preview sessions
                        // that open and close between two polls, and server lifecycle.
                        if matches!(
                            method.as_str(),
                            "terminal.attach" | "terminal.observe" | "subscribeTerminalMetadata" | "subscribePreviewEvents" | "orchestration.subscribeCommandOutput" | "subscribeServerLifecycle" | "workflows.subscribe"
                        ) {
                            self.resource_events.entry(route.clone()).or_default().push(item.clone());
                        }
                        if method == "subscribeAuthAccess" {
                            let snapshot = self.resources.entry(route).or_insert(Value::Null);
                            fold_access(snapshot, item);
                        } else {
                            self.resources.insert(route, item);
                        }
                    } else if let Route::LinkedThread { watch, .. } = route {
                        if let Some((_, view)) = self.linked_threads.get_mut(&watch) {
                            view.fold(item);
                        }
                    } else {
                        self.state.fold(route, item);
                    }
                    changed = true;
                }
                Incoming::Reply(id, reply) => {
                    self.awaiting.remove(&id);
                    self.replies.insert(id, reply);
                }
                Incoming::Chunk(id, values) => {
                    self.chunks.entry(id).or_default().extend(values);
                    changed = true;
                }
            }
        }
        changed | self.fold_older_settled_replies()
    }
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
    /// How this connection authorizes, for requests of the client's own such as `api_get`.
    pub fn auth(&self) -> &Auth {
        &self.auth
    }
    pub fn state(&self) -> &State {
        &self.state
    }
    /// The state to edit directly. Typed views ([`State::shell`], [`ThreadView::model`]) are
    /// dropped and rebuilt on their next read.
    pub fn state_mut(&mut self) -> &mut State {
        self.state.forget_derived();
        &mut self.state
    }
    /// The shell lists to edit directly, keeping the thread views' typed models.
    pub fn shell_lists_mut(&mut self) -> [&mut Vec<Value>; 3] {
        self.state.shell_model.clear();
        [&mut self.state.projects, &mut self.state.threads, &mut self.state.archived]
    }
    /// Moves finished replies and stream chunks to `to`, where the UI polls for them.
    pub fn hand_off(&mut self, to: &mut Net) {
        to.replies.extend(self.replies.drain());
        for (id, values) in self.chunks.drain() {
            to.chunks.entry(id).or_default().extend(values);
        }
    }
    pub fn watch_linked_thread(&mut self, environment: &str, thread: &str) -> u64 {
        let watch = next_id();
        let route = Route::LinkedThread { watch, environment: environment.to_owned(), thread: thread.to_owned() };
        self.linked_threads.insert(watch, (route.clone(), LinkedThreadView { thread: ThreadView::live(), ..LinkedThreadView::default() }));
        let _ = self.tx.send(Command::Watch(route));
        watch
    }
    pub fn linked_thread(&self, watch: u64) -> Option<&LinkedThreadView> {
        self.linked_threads.get(&watch).map(|(_, view)| view)
    }
    pub fn merge_linked_history(&mut self, watch: u64, window: u64, cursor: &str, page: &Value) -> Option<bool> {
        self.linked_threads.get_mut(&watch)?.1.merge_history(window, cursor, page)
    }
    pub fn unwatch_linked_thread(&mut self, watch: u64) {
        if let Some((route, _)) = self.linked_threads.remove(&watch) {
            let _ = self.tx.send(Command::Unwatch(route));
        }
    }
    pub fn watch_thread(&mut self, thread_id: &str) {
        self.kept_only.remove(thread_id);
        if self.state.thread_views.contains_key(thread_id) {
            return;
        }
        self.state
            .thread_views
            .insert(thread_id.to_owned(), ThreadView::live());
        let _ = self
            .tx
            .send(Command::Watch(Route::Thread(thread_id.to_owned())));
    }
    /// Follows a thread for a background reader (the running-thread keep-alive) without claiming
    /// it: [`Net::release_thread`] then drops it unless something watched it meanwhile.
    pub fn keep_thread(&mut self, thread_id: &str) {
        if self.state.thread_views.contains_key(thread_id) {
            return;
        }
        self.watch_thread(thread_id);
        self.kept_only.insert(thread_id.to_owned());
    }
    pub fn release_thread(&mut self, thread_id: &str) {
        if self.kept_only.remove(thread_id) {
            self.unwatch_thread(thread_id);
        }
    }
    pub fn unwatch_thread(&mut self, thread_id: &str) {
        self.state.thread_views.remove(thread_id);
        let _ = self
            .tx
            .send(Command::Unwatch(Route::Thread(thread_id.to_owned())));
    }
    pub fn watch_vcs(&mut self, cwd: &str) {
        if self.state.vcs.contains_key(cwd) {
            return;
        }
        self.state.vcs.insert(cwd.to_owned(), json!({"local":null,"remote":null}));
        let _ = self.tx.send(Command::Watch(Route::Vcs(cwd.to_owned())));
    }
    /// Resubscribes a status stream that ended in an error, keeping the error until a snapshot lands.
    pub fn retry_vcs(&mut self, cwd: &str) {
        if self.state.vcs.get(cwd).is_some_and(|v| v.get("error").is_some()) {
            let _ = self.tx.send(Command::Watch(Route::Vcs(cwd.to_owned())));
        }
    }
    pub fn unwatch_vcs(&mut self, cwd: &str) {
        self.state.vcs.remove(cwd);
        let _ = self.tx.send(Command::Unwatch(Route::Vcs(cwd.to_owned())));
    }
    /// Subscribe to a snapshot stream; the transport reconnects and reapplies its payload.
    pub fn watch_resource(&mut self, method: &str, payload: Value) {
        let route = Route::Resource(method.into(), payload.to_string());
        if self.resources.contains_key(&route) {
            return;
        }
        self.resources.insert(route.clone(), Value::Null);
        let _ = self.tx.send(Command::Watch(route));
    }
    pub fn resource(&self, method: &str, payload: Value) -> Option<&Value> {
        self.resources
            .get(&Route::Resource(method.into(), payload.to_string()))
            .filter(|v| !v.is_null())
    }
    /// Drains ordered terminal events; snapshots alone cannot preserve burst output.
    pub fn take_resource_events(&mut self, method: &str, payload: Value) -> Vec<Value> {
        self.resource_events.remove(&Route::Resource(method.into(), payload.to_string())).unwrap_or_default()
    }
    /// Whether a [`Net::watch_resource`] subscription is open, answered or not.
    pub fn watching(&self, method: &str, payload: Value) -> bool {
        self.resources.contains_key(&Route::Resource(method.into(), payload.to_string()))
    }
    pub fn unwatch_resource(&mut self, method: &str, payload: Value) {
        let route = Route::Resource(method.into(), payload.to_string());
        self.resource_events.remove(&route);
        if self.resources.remove(&route).is_some() {
            let _ = self.tx.send(Command::Unwatch(route));
        }
    }
    /// Authenticated HTTP operations share the RPC reply channel and never block the UI.
    pub fn http_request(&mut self, method: &str, path: &str, payload: Value) -> u64 {
        self.http_operation(method, path, &[], 30, HttpPayload::Json(payload), None)
    }

    /// Speech inference and model downloads can take longer than ordinary settings requests.
    pub fn voice_request(
        &mut self, method: &str, path: &str, query: &[(&str, &str)], seconds: u64,
        payload: Value,
    ) -> u64 {
        self.http_operation(method, path, query, seconds, HttpPayload::Json(payload), None)
    }

    pub fn voice_audio(
        &mut self, path: &str, query: &[(&str, &str)], seconds: u64, bytes: std::sync::Arc<[u8]>,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> u64 {
        self.http_operation("POST", path, query, seconds, HttpPayload::Pcm(bytes), Some(cancelled))
    }

    pub fn voice_cleanup(
        &mut self, payload: Value, cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> u64 {
        self.http_operation("POST", "/api/voice/post-process", &[], 30 * 60, HttpPayload::Json(payload), Some(cancelled))
    }

    fn http_operation(
        &mut self, method: &str, path: &str, query: &[(&str, &str)], seconds: u64,
        payload: HttpPayload, cancelled: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    ) -> u64 {
        let id = next_id();
        let base = self.base_url.clone();
        let auth = self.auth.clone();
        let method = method.to_owned();
        let path = path.to_owned();
        let query: Vec<_> = query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let tx = self.incoming_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let result = (|| {
                if !path.starts_with("/api/") {
                    return Err(json!({"message":"Unsupported API path"}));
                }
                let mut url =
                    url::Url::parse(&base).map_err(|e| json!({"message":e.to_string()}))?;
                url.set_path(&path);
                url.set_query(None);
                if !query.is_empty() { url.query_pairs_mut().extend_pairs(query.iter()); }
                url.set_fragment(None);
                let agent = ureq::AgentBuilder::new().redirects(0).timeout(std::time::Duration::from_secs(seconds)).build();
                let response = auth::send(&auth, &agent, &method, url.as_str(), |req| {
                    if cancelled.as_ref().is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Acquire)) {
                        return Err(ureq::Error::from(std::io::Error::new(std::io::ErrorKind::Interrupted, "Dictation cancelled")));
                    }
                    match &payload {
                        _ if method == "GET" => req.call(),
                        HttpPayload::Json(value) => req.send_json(value),
                        HttpPayload::Pcm(bytes) => req.set("Content-Type", "application/octet-stream").send_bytes(bytes),
                    }
                });
                let response = response.map_err(auth::Failed::json)?;
                if response.status() == 204 { return Ok(Value::Null); }
                response.into_json::<Value>().map_err(|e| json!({"message":e.to_string()}))
            })();
            let _ = tx.send(Incoming::Reply(id, result));
            wake();
        });
        id
    }
    /// Fetches the history page before a bounded thread's window; `merge_history` applies the reply.
    pub fn load_earlier(&mut self, thread_id: &str) -> Option<(u64, String)> {
        let cursor = self.state.thread_views.get(thread_id)?.history_cursor.clone()?;
        let id = self.history_page(thread_id, &[("cursor", cursor.as_str()), ("deferWork", "1")])?;
        Some((id, cursor))
    }
    /// Fetches the next page of the work deferred behind `anchor`; `merge_work` applies the reply.
    pub fn load_work(&mut self, thread_id: &str, anchor: &str) -> Option<(u64, String)> {
        let cursor = self.state.work_cursor(thread_id, anchor)?.to_owned();
        let id = self.history_page(thread_id, &[("cursor", cursor.as_str()), ("view", "work"), ("throughEntryId", anchor)])?;
        Some((id, cursor))
    }
    /// Fetches a thread's whole transcript (`threadTranscript`), on the RPC reply channel.
    pub fn thread_transcript(&mut self, thread_id: &str) -> Option<u64> {
        self.thread_get(thread_id, "transcript", &[])
    }
    fn history_page(&self, thread_id: &str, query: &[(&str, &str)]) -> Option<u64> {
        self.thread_get(thread_id, "history", query)
    }
    fn thread_get(&self, thread_id: &str, view: &str, query: &[(&str, &str)]) -> Option<u64> {
        let id = next_id();
        let mut url = url::Url::parse(&self.base_url).ok()?;
        url.path_segments_mut().ok()?.clear().extend(["api", "orchestration", "threads", thread_id, view]);
        url.query_pairs_mut().clear().extend_pairs(query.iter().copied());
        url.set_fragment(None);
        let auth = self.auth.clone();
        let tx = self.incoming_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let agent = ureq::AgentBuilder::new().redirects(0).timeout(std::time::Duration::from_secs(30)).build();
            let result = auth::send(&auth, &agent, "GET", url.as_str(), |req| req.set("x-t3-orchestration-protocol", "2").call())
                .map_err(auth::Failed::json)
                .and_then(|response| response.into_json::<Value>().map_err(|e| json!({"message":e.to_string()})));
            let _ = tx.send(Incoming::Reply(id, result));
            wake();
        });
        Some(id)
    }
    /// POSTs a file's bytes to an `attachments.createUploadUrl` URL, on the RPC reply channel.
    pub fn upload_file(&mut self, relative_url: &str, path: &std::path::Path, mime: &str) -> u64 {
        let id = next_id();
        let url = upload_url(&self.base_url, relative_url);
        let auth = self.auth.clone();
        let path = path.to_owned();
        let mime = mime.to_owned();
        let tx = self.incoming_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let url = url?;
                let bytes = std::fs::read(&path).map_err(|e| json!({"message":e.to_string()}))?;
                let agent = ureq::AgentBuilder::new().redirects(0).timeout(std::time::Duration::from_secs(600)).build();
                auth::send(&auth, &agent, "POST", &url, |req| req.set("Content-Type", &mime).send_bytes(&bytes)).map(|_| Value::Null).map_err(|failed| json!({"message": failed.text()}))
            })();
            let _ = tx.send(Incoming::Reply(id, result));
            wake();
        });
        id
    }
    pub fn request(&mut self, tag: &str, mut payload: Value) -> u64 {
        let id = next_id();
        self.prepare_older_settled_search(id, tag, &mut payload);
        if self
            .tx
            .send(Command::Request(id, tag.to_owned(), payload))
            .is_err()
        {
            self.replies
                .insert(id, Err(json!({"message":"network worker stopped"})));
        } else {
            if self.awaiting.len() >= MAX_AWAITING
                && let Some(oldest) = self.awaiting.iter().min_by_key(|(id, _)| **id).map(|(id, _)| *id)
            {
                self.awaiting.remove(&oldest);
            }
            let sent = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
            self.awaiting.insert(id, (tag.to_owned(), sent));
        }
        id
    }
    /// Requests still waiting on their reply, for web's slow-request warning: id, method and
    /// when each was sent (unix ms).
    pub fn awaiting(&self) -> impl Iterator<Item = (u64, &str, i64)> {
        self.awaiting.iter().map(|(id, (method, sent))| (*id, method.as_str(), *sent))
    }
    /// An id no server will answer, for a reply this client is handed instead (see [`Net::put_reply`]).
    pub fn reserve_id(&self) -> u64 {
        next_id()
    }
    /// Answers `id` as the server would, for a request that other clients carried.
    pub fn put_reply(&mut self, id: u64, reply: Reply) {
        self.replies.insert(id, reply);
    }
    pub fn take_reply(&mut self, id: u64) -> Option<Reply> {
        self.replies.remove(&id)
    }
    /// Stream items a pending [`Net::request`] has received so far; its reply arrives on `Exit`.
    pub fn take_chunks(&mut self, id: u64) -> Vec<Value> {
        self.chunks.remove(&id).unwrap_or_default()
    }
    pub fn dispatch(&mut self, mut command: Value) -> u64 {
        if command.get("commandId").is_none() {
            command["commandId"] = json!(uuid());
        }
        self.request("orchestration.dispatchCommand", command)
    }
    /// Accepts the launchThread payload; supplies a fresh command id if omitted.
    pub fn launch_thread(&mut self, mut payload: Value) -> u64 {
        if payload.get("commandId").is_none() {
            payload["commandId"] = json!(uuid());
        }
        self.request("orchestration.launchThread", payload)
    }
    /// Drops this client's socket and exercises the normal reconnect/resume path.
    pub fn reconnect(&mut self) {
        let _ = self.tx.send(Command::Reconnect);
    }
}
impl Drop for Net {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Stop);
    }
}
/// A WebSocket to one of the server's `/api` routes as this client, such as the preview frame
/// stream. Reads time out after `read_timeout`, so the caller's loop can also write.
/// What an [`Net::in_memory_sent`] connection was sent.
#[cfg(feature = "test-support")]
pub struct Sent(Receiver<Command>);

#[cfg(feature = "test-support")]
impl Sent {
    /// Requests sent since the last call, in order: id, method, payload.
    pub fn requests(&self) -> Vec<(u64, String, Value)> {
        self.0
            .try_iter()
            .filter_map(|command| match command {
                Command::Request(id, tag, payload) => Some((id, tag, payload)),
                _ => None,
            })
            .collect()
    }
}

pub fn api_socket(
    base: &str,
    auth: &Auth,
    path: &str,
    query: &str,
    read_timeout: std::time::Duration,
) -> Result<tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>, String> {
    use tungstenite::client::IntoClientRequest;
    use tungstenite::stream::MaybeTlsStream;
    if !path.starts_with("/api/") {
        return Err("Unsupported API path".into());
    }
    let mut url = url::Url::parse(base).map_err(|e| e.to_string())?;
    let (scheme, http) = match url.scheme() {
        "https" | "wss" => ("wss", "https"),
        "http" | "ws" => ("ws", "http"),
        _ => return Err("unsupported server URL scheme".into()),
    };
    url.set_path(path);
    url.set_query(Some(query).filter(|q| !q.is_empty()));
    url.set_fragment(None);
    // As `auth::send`: a refused DPoP token is renewed and the upgrade tried once more.
    let mut rejected: Option<String> = None;
    let mut socket = loop {
        // The server checks an upgrade's proof against the request as HTTP.
        url.set_scheme(http).map_err(|_| "invalid server URL")?;
        let (headers, token) = auth.headers("GET", url.as_str(), rejected.as_deref())?;
        url.set_scheme(scheme).map_err(|_| "invalid server URL")?;
        let mut req = url.as_str().into_client_request().map_err(|e| e.to_string())?;
        for (name, value) in headers {
            req.headers_mut().insert(name, value.parse().map_err(|_| "invalid authorization header")?);
        }
        match tungstenite::connect(req) {
            Ok((socket, _)) => break socket,
            Err(tungstenite::Error::Http(response)) if response.status() == 401 && token.is_some() && rejected.is_none() => rejected = token,
            Err(error) => return Err(error.to_string()),
        }
    };
    let tcp = match socket.get_mut() {
        MaybeTlsStream::Plain(tcp) => tcp,
        MaybeTlsStream::Rustls(tls) => &mut tls.sock,
        _ => return Err("unsupported TLS stream".into()),
    };
    tcp.set_read_timeout(Some(read_timeout)).map_err(|e| e.to_string())?;
    tcp.set_write_timeout(Some(std::time::Duration::from_secs(5))).map_err(|e| e.to_string())?;
    Ok(socket)
}
fn api_url(base: &str, path: &str, query: &str) -> Result<url::Url, String> {
    if !path.starts_with("/api/") {
        return Err("Unsupported API path".into());
    }
    let mut url = url::Url::parse(base).map_err(|e| e.to_string())?;
    url.set_path(path);
    url.set_query(Some(query).filter(|q| !q.is_empty()));
    url.set_fragment(None);
    Ok(url)
}
fn api_body(response: ureq::Response, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(response.into_reader(), limit), &mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}
/// The body of a GET on one of the server's `/api` routes as this client, at most `limit` bytes.
pub fn api_get(base: &str, auth: &Auth, path: &str, query: &str, limit: u64) -> Result<Vec<u8>, String> {
    let url = api_url(base, path, query)?;
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    api_body(auth::send(auth, &agent, "GET", url.as_str(), |req| req.call()).map_err(auth::Failed::text)?, limit)
}
/// A POST of `body` to one of the server's `/api` routes as this client.
pub fn api_post(base: &str, auth: &Auth, path: &str, query: &str, content_type: &str, body: &[u8]) -> Result<(), String> {
    let url = api_url(base, path, query)?;
    let agent = ureq::AgentBuilder::new().redirects(0).timeout(std::time::Duration::from_secs(120)).build();
    auth::send(auth, &agent, "POST", url.as_str(), |req| req.set("Content-Type", content_type).send_bytes(body)).map(|_| ()).map_err(auth::Failed::text)
}
/// The body of an empty POST to one of the server's `/api` routes as this client, at most `limit` bytes.
pub fn api_post_read(base: &str, auth: &Auth, path: &str, query: &str, limit: u64) -> Result<Vec<u8>, String> {
    let url = api_url(base, path, query)?;
    let agent = ureq::AgentBuilder::new().redirects(0).timeout(std::time::Duration::from_secs(20)).build();
    api_body(auth::send(auth, &agent, "POST", url.as_str(), |req| req.call()).map_err(auth::Failed::text)?, limit)
}
/// A JSON POST on one of the server's `/api` routes, its response body at most `limit` bytes.
pub fn api_post_json(base: &str, auth: &Auth, path: &str, query: &str, body: &Value, timeout: std::time::Duration, limit: u64) -> Result<Vec<u8>, String> {
    let url = api_url(base, path, query)?;
    let agent = ureq::AgentBuilder::new().redirects(0).timeout(timeout).build();
    let body = body.to_string();
    api_body(auth::send(auth, &agent, "POST", url.as_str(), |req| req.set("Content-Type", "application/json").send_string(&body)).map_err(auth::Failed::text)?, limit)
}
/// The absolute URL of a signed upload path; nothing outside the server's upload route.
pub fn upload_url(base: &str, relative_url: &str) -> Result<String, Value> {
    if !relative_url.starts_with("/api/attachments/upload/") {
        return Err(json!({"message":"Unsupported upload path"}));
    }
    url::Url::parse(base)
        .and_then(|base| base.join(relative_url))
        .map(|url| url.to_string())
        .map_err(|e| json!({"message":e.to_string()}))
}
pub fn uuid() -> String {
    ::uuid::Uuid::new_v4().to_string()
}

/// Exchanges a one-time pairing/bootstrap credential for a reusable bearer token.
pub fn exchange_bootstrap(base: &str, credential: &str) -> Result<String, String> {
    let response: Value = ureq::post(&format!("{}/oauth/token", base.trim_end_matches('/')))
        .send_form(&[
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange",
            ),
            ("subject_token", credential),
            (
                "subject_token_type",
                "urn:t3:params:oauth:token-type:environment-bootstrap",
            ),
            (
                "requested_token_type",
                "urn:ietf:params:oauth:token-type:access_token",
            ),
        ])
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    response["access_token"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "token response has no access_token".into())
}
/// Splits a /pair#token= URL, decoding its credential without sending it to the server.
pub fn parse_pairing_url(input: &str) -> Result<(String, String), String> {
    let mut url = url::Url::parse(input).map_err(|e| e.to_string())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.path() != "/pair"
    {
        return Err("expected an http(s) /pair URL".into());
    }
    let token = url::form_urlencoded::parse(url.fragment().unwrap_or("").as_bytes())
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty())
        .ok_or("pairing URL has no token")?;
    url.set_fragment(None);
    url.set_query(None);
    url.set_path("");
    Ok((url.as_str().trim_end_matches('/').to_owned(), token))
}
fn fold_access(state: &mut Value, event: Value) {
    if event["type"] == "snapshot" {
        *state = event;
        return;
    }
    if event["error"].is_object() {
        *state = event;
        return;
    }
    if event["revision"].as_u64() <= state["revision"].as_u64() {
        return;
    }
    let (field, key, remove) = match event["type"].as_str() {
        Some("clientUpserted") => ("clientSessions", "sessionId", false),
        Some("clientRemoved") => ("clientSessions", "sessionId", true),
        Some("pairingLinkUpserted") => ("pairingLinks", "id", false),
        Some("pairingLinkRemoved") => ("pairingLinks", "id", true),
        _ => return,
    };
    if let Some(rows) = state["payload"][field].as_array_mut() {
        rows.retain(|v| v[key] != event["payload"][key]);
        if !remove {
            rows.push(event["payload"].clone());
        }
    }
    state["revision"] = event["revision"].clone();
}

impl ThreadView {
    fn fold(&mut self, item: Value) {
        match item["kind"].as_str().unwrap_or("") {
            "snapshot" => {
                let mut fresh = item["projection"].clone();
                let kept = projection::kept_before(&self.projection, &fresh);
                self.sequence = item["snapshotSequence"].as_u64().unwrap_or(0);
                self.synchronized = false;
                if kept.is_empty() {
                    self.history_cursor = item["historyCursor"].as_str().map(str::to_owned);
                    self.has_more_history = item["hasMoreHistory"] == true;
                } else {
                    // A reconnect keeps the turns already shown; paging resumes before them.
                    projection::merge_older(&mut fresh, &kept);
                }
                self.projection = fresh;
                self.edits.clear();
                self.bump((Change::From(0), Change::From(0)));
                self.derived.clear();
            }
            "synchronized" => self.synchronized = true,
            "event" => {
                let seq = item["sequence"].as_u64().unwrap_or(0);
                if seq > self.sequence {
                    self.apply(&item["event"]);
                    self.sequence = seq;
                }
            }
            _ => {}
        }
    }
}

impl LinkedThreadView {
    fn fold(&mut self, item: Value) {
        match item["kind"].as_str() {
            Some("error") => {
                self.error = Some(item["error"].clone());
                self.thread.synchronized = false;
                self.window += 1;
            }
            Some("snapshot") => {
                self.window += 1;
                self.snapshot_sequence = item["snapshotSequence"].as_u64().unwrap_or_default();
                self.thread.fold(item);
                // The peer stream does not opt in to the completion marker.
                self.thread.synchronized = true;
                self.error = None;
            }
            _ if self.thread.synchronized => self.thread.fold(item),
            _ => {}
        }
    }

    fn merge_history(&mut self, window: u64, cursor: &str, page: &Value) -> Option<bool> {
        let thread = &mut self.thread;
        if self.window != window || thread.history_cursor.as_deref() != Some(cursor) {
            return None;
        }
        let next = page["nextCursor"].as_str().filter(|_| page["hasMoreHistory"] == true);
        if page["snapshotSequence"].as_u64().is_none_or(|seq| seq < self.snapshot_sequence)
            || (page["hasMoreHistory"] == true && (next.is_none() || next == Some(cursor)))
        {
            return Some(false);
        }
        let changed = projection::merge_older(&mut thread.projection, projection::rows(page, "items"));
        for agent in projection::rows(page, "subagents") {
            if !projection::rows(&thread.projection, "subagents").iter().any(|v| v["id"] == agent["id"]) {
                if let Some(agents) = thread.projection["subagents"].as_array_mut() {
                    agents.push(agent.clone());
                }
            }
        }
        thread.history_cursor = next.map(str::to_owned);
        thread.has_more_history = next.is_some();
        thread.bump(changed);
        Some(true)
    }
}

#[cfg(test)]
mod linked_thread_tests {
    use super::*;

    #[test]
    fn a_page_from_a_previous_peer_snapshot_cannot_replace_current_history() {
        let mut view = LinkedThreadView::default();
        let snapshot = |sequence| json!({
            "kind":"snapshot", "snapshotSequence":sequence, "historyCursor":"cursor",
            "hasMoreHistory":true, "projection":{"thread":{"id":"thread"},"visibleTurnItems":[]}
        });
        view.fold(snapshot(5));
        let previous = view.window;
        view.fold(snapshot(8));
        let page = |sequence, next: &str| json!({
            "snapshotSequence":sequence,"items":[],"hasMoreHistory":true,"nextCursor":next
        });
        assert_eq!(view.merge_history(previous, "cursor", &page(5, "older")), None);
        assert_eq!(view.merge_history(view.window, "cursor", &page(5, "older")), Some(false));
        assert_eq!(view.merge_history(view.window, "cursor", &page(8, "cursor")), Some(false));
        assert_eq!(view.merge_history(view.window, "cursor", &page(8, "older")), Some(true));
        assert_eq!(view.thread.history_cursor.as_deref(), Some("older"));
    }
}

impl State {
    /// Prepends an `OrchestrationV2ThreadHistoryPage` fetched with `cursor`. A page for a cursor the
    /// view has moved past (a newer snapshot or page) is dropped.
    pub fn merge_history(&mut self, thread_id: &str, cursor: &str, page: &Value) {
        let Some(view) = self.thread_views.get_mut(thread_id) else { return };
        if view.history_cursor.as_deref() != Some(cursor) {
            return;
        }
        let changed = projection::merge_older(&mut view.projection, projection::rows(page, "items"));
        view.bump(changed);
        view.history_cursor = page["nextCursor"].as_str().map(str::to_owned);
        view.has_more_history = page["hasMoreHistory"] == true;
    }
    /// The cursor of the work the server deferred behind `anchor`, while some is left.
    pub fn work_cursor(&self, thread_id: &str, anchor: &str) -> Option<&str> {
        let view = self.thread_views.get(thread_id)?;
        let row = projection::rows(&view.projection, "visibleTurnItems").iter().find(|r| r["sourceItemId"] == anchor)?;
        row["item"]["deferredWork"]["cursor"].as_str()
    }
    /// Applies a page of `anchor`'s deferred work fetched with `cursor` (`loadEarlierHistory` with
    /// a `workAnchorId`). `Ok(true)` means more is deferred and the next page should be asked for.
    /// A reply the anchor moved past fails while its work is still deferred.
    pub fn merge_work(&mut self, thread_id: &str, anchor: &str, cursor: &str, page: &Value) -> Result<bool, String> {
        match self.work_cursor(thread_id, anchor) {
            None => return Ok(false),
            Some(current) if current != cursor => return Err("Work history changed. Retry loading it.".into()),
            Some(_) => {}
        }
        let next = page["nextCursor"].as_str().filter(|c| !c.is_empty());
        if next == Some(cursor) {
            return Err("Work history did not advance.".into());
        }
        let Some(view) = self.thread_views.get_mut(thread_id) else { return Ok(false) };
        let changed = projection::merge_work(&mut view.projection, anchor, projection::rows(page, "items"), next);
        view.bump(changed);
        Ok(next.is_some())
    }
    fn fold(&mut self, route: Route, item: Value) {
        match route {
            Route::Resource(..) | Route::LinkedThread { .. } => {}
            Route::Config => {
                if item["type"] == "snapshot" {
                    // Snapshots never carry published themes, usage-limit sources or host
                    // pressure: keep them until their own events replace them
                    // (`applyServerConfigProjection`).
                    let mut config = item["config"].clone();
                    for key in ["environmentThemes", "usageLimitSources", "hostPressure"] {
                        if let Some(kept) = self.config.as_ref().and_then(|c| c.get(key)).filter(|v| !v.is_null())
                            && config.get(key).is_none_or(Value::is_null)
                            && config.is_object()
                        {
                            config[key] = kept.clone();
                        }
                    }
                    self.config = Some(config);
                    return;
                }
                if item["type"] == "keybindingsUpdated" {
                    self.keybindings_revision += 1;
                }
                if let Some(config) = &mut self.config {
                    let payload = item.get("payload").unwrap_or(&item);
                    match item["type"].as_str().unwrap_or("") {
                        "environmentThemesUpdated" => {
                            config["environmentThemes"] = payload["themes"].clone()
                        }
                        "usageLimitSourcesUpdated" => {
                            config["usageLimitSources"] = payload["sources"].clone()
                        }
                        "hostPressureUpdated" => config["hostPressure"] = payload.clone(),
                        _ => {
                            if let Some(fields) = payload.as_object() {
                                for (k, v) in fields {
                                    if k != "type" && k != "version" {
                                        config[k] = v.clone();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Route::Shell => {
                if let Some(sequence) = item["sequence"].as_u64() {
                    if sequence <= self.shell_sequence {
                        return;
                    }
                    self.shell_sequence = sequence;
                }
                self.shell_revision += 1;
                match item["kind"].as_str().unwrap_or("") {
                    "snapshot" => {
                        let s = &item["snapshot"];
                        if let Some(roots) = item["resolvedRepositoryIdentityRoots"].as_array() {
                            for project in &mut self.projects {
                                if let Some(candidate) =
                                    projection::rows(s, "projects").iter().find(|p| {
                                        p["id"] == project["id"]
                                            && p["workspaceRoot"] == project["workspaceRoot"]
                                    })
                                {
                                    if roots.contains(&project["workspaceRoot"])
                                        || (project["repositoryIdentity"].is_null()
                                            && !candidate["repositoryIdentity"].is_null())
                                    {
                                        project["repositoryIdentity"] =
                                            candidate["repositoryIdentity"].clone();
                                    }
                                }
                            }
                            return;
                        }
                        let mut projects = projection::rows(s, "projects").to_vec();
                        for project in &mut projects {
                            retain_identity(&self.projects, project);
                        }
                        self.projects = projects;
                        self.threads = projection::rows(s, "threads").to_vec();
                        self.archived = projection::rows(s, "archivedThreads").to_vec();
                        self.older_settled = older_settled::OlderSettled::from_snapshot(&s["olderSettled"]);
                        self.shell_sequence = s["snapshotSequence"].as_u64().unwrap_or(0);
                        self.shell_ready = false;
                    }
                    "synchronized" => self.shell_ready = true,
                    "project.updated" => {
                        let mut project = item["project"].clone();
                        retain_identity(&self.projects, &mut project);
                        projection::upsert(&mut self.projects, project);
                    }
                    "project.removed" => self.projects.retain(|p| p["id"] != item["projectId"]),
                    "thread.updated" => {
                        let row = item["thread"].clone();
                        let active = item["location"] != "archive";
                        if let Some(older) = &mut self.older_settled {
                            let prior = self.threads.iter().find(|t| local_shell_row(t) && t["id"] == row["id"]);
                            older.thread_updated(prior, &row, active, self.shell_sequence);
                        }
                        let (remove, upsert) = if active {
                            (&mut self.archived, &mut self.threads)
                        } else {
                            (&mut self.threads, &mut self.archived)
                        };
                        remove.retain(|t| !local_shell_row(t) || t["id"] != row["id"]);
                        if let Some(previous) = upsert.iter_mut().find(|t| local_shell_row(t) && t["id"] == row["id"]) {
                            *previous = row;
                        } else {
                            upsert.push(row);
                        }
                    }
                    "thread.removed" => {
                        let rows = if item["location"] == "archive" {
                            &mut self.archived
                        } else {
                            if let Some(older) = &mut self.older_settled
                                && let Some(id) = item["threadId"].as_str()
                            {
                                older.thread_removed(id, self.shell_sequence);
                            }
                            &mut self.threads
                        };
                        rows.retain(|t| !local_shell_row(t) || t["id"] != item["threadId"]);
                    }
                    _ => {}
                }
            }
            Route::Thread(id) => {
                let Some(view) = self.thread_views.get_mut(&id) else {
                    return;
                };
                view.fold(item);
            }
            Route::Vcs(cwd) => {
                let value = self
                    .vcs
                    .entry(cwd)
                    .or_insert(json!({"local":null,"remote":null}));
                for key in ["local", "remote"] {
                    if let Some(part) = item.get(key) {
                        value[key] = part.clone();
                    }
                }
                if let Some(error) = item.get("error") {
                    value["error"] = error.clone();
                } else if !value["local"].is_null() {
                    if let Some(map) = value.as_object_mut() {
                        map.remove("error");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// Reserved client-only field on shell rows copied out of parked environments.
pub const SHELL_ENVIRONMENT_TAG: &str = "_environment";

fn local_shell_row(row: &Value) -> bool {
    row.get(SHELL_ENVIRONMENT_TAG).is_none()
}

fn retain_identity(previous: &[Value], project: &mut Value) {
    if project["repositoryIdentity"].is_null() {
        if let Some(old) = previous
            .iter()
            .find(|p| p["id"] == project["id"] && p["workspaceRoot"] == project["workspaceRoot"])
        {
            if let Some(identity) = old.get("repositoryIdentity") {
                project["repositoryIdentity"] = identity.clone();
            }
        }
    }
}
