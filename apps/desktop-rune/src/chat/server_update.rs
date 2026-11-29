//! A server self-update in flight (client-runtime state/server.ts `updateServer`): the progress
//! stream (or the one-shot request on older servers), the desktop app's commit, then the
//! restarted server's `ready` that proves the version took. The chat banner and Settings › About
//! both read [`status`] and start one with [`start`].
use std::collections::HashMap;

use crate::{App, env};
use crate::data::s;
use serde_json::{Value, json};

/// Covers the service launcher's 30-minute trial and a final restart of the old version.
const RESUME_TIMEOUT_MS: i64 = 32 * 60 * 1000;
/// Desktop commits tried before giving up on the app installing the prepared update.
const MAX_COMMITS: u8 = 3;
use crate::shell::lifecycle::METHOD as LIFECYCLE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Downloading,
    Installing,
    Resuming,
}

impl Stage {
    /// `serverUpdateStageLabel`.
    pub fn label(self) -> &'static str {
        match self {
            Stage::Downloading | Stage::Installing => "Downloading…",
            Stage::Resuming => "Restarting…",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    Running { stage: Stage, from: String, target: String },
    Failed { stage: Stage, from: String, target: String, message: String },
}

#[derive(Default)]
enum Step {
    #[default]
    None,
    /// The update request: its id and whether it streams progress.
    Request(u64, bool),
    Commit(u64, Value),
    /// Waiting for the restarted server's `ready`, until the deadline.
    Resume { result: Value, deadline: i64, disconnected: bool, nudged: i64 },
}

/// One server's update.
#[derive(Default)]
pub struct State {
    status: Status,
    step: Step,
    /// `capabilities.serverSelfUpdate` when the update started.
    method: String,
    progressed: bool,
    terminal: Option<Value>,
    commits: u8,
    /// The failure the user dismissed (isServerUpdateFailureDismissed).
    dismissed: bool,
    /// The machine label whose outcome toasts, for an update started from another machine's row.
    announce: Option<String>,
}

/// Each environment's update, by environment key.
#[derive(Default)]
pub struct Updates(HashMap<String, State>);

pub fn status(app: &App) -> &Status {
    status_on(app, &app.ui.env.active)
}

pub fn status_on<'a>(app: &'a App, key: &str) -> &'a Status {
    crate::shell::sidebar::everything::server_status(app, key)
        .unwrap_or_else(|| app.ui.chat.server_update.0.get(key).map_or(&Status::Idle, State::status))
}

pub fn dismissed(app: &App, key: &str) -> bool {
    matches!(status_on(app, key), Status::Failed { .. })
        && app.ui.chat.server_update.0.get(key).is_some_and(|update| update.dismissed)
}

pub(crate) fn clear_failure(app: &mut App, key: &str) {
    let updates = &mut app.ui.chat.server_update.0;
    if updates.get(key).is_some_and(|update| matches!(update.status, Status::Failed { .. })) {
        updates.remove(key);
    }
}

/// Sets the status as-is, for scenes.
pub fn show(app: &mut App, status: Status) {
    show_on(app, &app.ui.env.active.clone(), status);
}

pub fn show_on(app: &mut App, key: &str, status: Status) {
    app.ui.chat.server_update.0.insert(key.to_owned(), State::at(status));
}

pub fn dismiss(app: &mut App, key: &str) {
    if let Some(update) = app.ui.chat.server_update.0.get_mut(key)
        && matches!(update.status, Status::Failed { .. })
    {
        update.dismissed = true;
    }
}

/// Updates this window's server to `target` (an exact npm version), unless one is running.
pub fn start(app: &mut App, target: &str) {
    start_on(app, &app.ui.env.active.clone(), target, None);
}

/// Updates environment `key`'s server; `announce` toasts its outcome under that label.
pub fn start_on(app: &mut App, key: &str, target: &str, announce: Option<String>) {
    if matches!(status_on(app, key), Status::Running { .. }) {
        return;
    }
    let Some(net) = env::net_of(app, key) else { return };
    let environment = net.state().config.as_ref().map_or(Value::Null, |c| c["environment"].clone());
    let update = State { announce, ..begin(&environment, net, target) };
    app.ui.chat.server_update.0.insert(key.to_owned(), update);
}

/// Starts updating the server behind `net`, whose config `environment` is, to `target`.
pub fn begin(environment: &Value, net: &mut s5_net::Net, target: &str) -> State {
    let from = Some(s(environment, "serverVersion")).filter(|v| !v.is_empty()).unwrap_or(target).to_owned();
    let streaming = environment["capabilities"]["serverSelfUpdateProgress"] == true;
    let method = s(&environment["capabilities"], "serverSelfUpdate").to_owned();
    let input = json!({"targetVersion": target});
    let id = net.request(if streaming { "server.updateServerWithProgress" } else { "server.updateServer" }, input);
    State { status: Status::Running { stage: Stage::Downloading, from, target: target.to_owned() }, step: Step::Request(id, streaming), method, ..State::default() }
}

impl State {
    pub fn status(&self) -> &Status {
        &self.status
    }
    /// An update standing at `status`, for scenes.
    pub fn at(status: Status) -> State {
        State { status, ..State::default() }
    }
    /// What the request in flight relayed: a parked server's results reach the active client.
    pub fn relayed(&self, active: Option<&mut s5_net::Net>) -> (Vec<Value>, Option<s5_net::Reply>) {
        let id = match self.step {
            Step::Request(id, _) | Step::Commit(id, _) => id,
            _ => return Default::default(),
        };
        active.map(|net| (net.take_chunks(id), net.take_reply(id))).unwrap_or_default()
    }
}

/// The transport dropped mid-request, as a restarting server does (isLegacyUpdateHandoffLoss).
pub(crate) fn transport_lost(cause: &Value) -> bool {
    s(cause, "_tag") == "TransportError"
}

/// `serverUpdateFailureMessage` on a reply's cause.
fn failure_message(cause: &Value) -> String {
    let error = crate::chat::timeline::rpc_failure(cause);
    match (s(error, "_tag"), s(error, "reason"), s(error, "message")) {
        ("ServerSelfUpdateError", reason, _) if !reason.is_empty() => format!("Server update failed: {reason}"),
        (_, _, message) if !message.is_empty() => message.to_owned(),
        _ => "Server update failed.".to_owned(),
    }
}

/// `serverUpdateStateForProgressEvent`'s stage, and the terminal result it may carry.
fn progress(event: &Value) -> (Option<Stage>, Option<&Value>) {
    match s(event, "type") {
        "progress" => (Some(if s(event, "stage") == "installing" { Stage::Installing } else { Stage::Downloading }), None),
        "complete" => {
            let result = &event["result"];
            let desktop = s(result, "method") == "desktop-app" && !s(result, "desktopUpdateToken").is_empty();
            (Some(if desktop { Stage::Installing } else { Stage::Resuming }), Some(result))
        }
        _ => (None, None),
    }
}

/// `resolveServerUpdateProgressResult` and the unary fallback: the accepted update, or why not.
fn resolve(target: &str, method: &str, streaming: bool, progressed: bool, terminal: Option<&Value>, reply: &Result<Value, Value>) -> Result<Value, String> {
    let handoff = matches!(method, "boot-service" | "respawn");
    let accepted = || json!({"targetVersion": target, "method": method});
    match reply {
        Ok(result) if !streaming => Ok(result.clone()),
        Ok(_) => terminal.cloned().ok_or_else(|| format!("The t3@{target} update ended before the server accepted the restart.")),
        Err(cause) if transport_lost(cause) => match terminal {
            Some(result) if streaming => Ok(result.clone()),
            _ if handoff && (progressed || !streaming) => Ok(accepted()),
            _ => Err(failure_message(cause)),
        },
        Err(cause) => Err(failure_message(cause)),
    }
}

enum Ready {
    /// Not this update's server yet.
    Skip,
    Done,
    Failed(String),
    /// The desktop app came back on another version: commit again.
    Recommit,
}

/// `matchesServerUpdateResumeEvent`, `waitForDesktopUpdateTarget` and
/// `validateServerUpdateReadyEvent` on one `ready` event.
fn ready(result: &Value, event: &Value, disconnected: bool) -> Ready {
    if s(event, "type") != "ready" {
        return Ready::Skip;
    }
    let target = s(result, "targetVersion");
    let version = s(&event["payload"]["environment"], "serverVersion");
    let outcome = &event["payload"]["updateOutcome"];
    let update_id = s(result, "updateId");
    if s(result, "method") == "desktop-app" && !s(result, "desktopUpdateToken").is_empty() {
        // Before the app restarts, the old server's own `ready` is still in the replay.
        if !disconnected {
            return Ready::Skip;
        }
        if version != target {
            return Ready::Recommit;
        }
    } else if (update_id.is_empty() && version != target) || (!update_id.is_empty() && s(outcome, "id") != update_id) {
        return Ready::Skip;
    }
    if update_id.is_empty() {
        return Ready::Done;
    }
    if s(outcome, "id") == update_id && s(outcome, "status") == "committed" && s(outcome, "targetVersion") == target && version == target {
        return Ready::Done;
    }
    let reason = s(outcome, "reason");
    Ready::Failed(if reason.is_empty() { "The service launcher resumed without committing the requested server version.".to_owned() } else { reason.to_owned() })
}

fn set_stage(state: &mut State, next: Stage) {
    if let Status::Running { stage, .. } = &mut state.status {
        *stage = next;
    }
}

fn fail(state: &mut State, message: String) {
    if let Status::Running { stage, from, target } = std::mem::take(&mut state.status) {
        state.status = Status::Failed { stage, from, target, message };
    }
    state.step = Step::None;
}

pub fn poll(app: &mut App) -> bool {
    if app.ui.chat.server_update.0.values().all(|update| matches!(update.step, Step::None)) {
        return false;
    }
    let mut updates = std::mem::take(&mut app.ui.chat.server_update.0);
    let mut lifecycle = std::mem::take(&mut app.ui.shell.lifecycle);
    let mut changed = false;
    updates.retain(|key, update| {
        if matches!(update.step, Step::None) {
            return true;
        }
        let now = app.now_ms;
        let (method, announce) = (update.method.clone(), update.announce.clone());
        let target = match &update.status {
            Status::Running { target, .. } => target.clone(),
            _ => return true,
        };
        let relayed = update.relayed(app.src.net());
        let updated = if let Some(net) = env::net_of(app, key) {
            advance(update, net, &mut lifecycle, key, now, relayed)
        } else {
            fail(update, format!("Could not confirm that the server resumed on t3@{target}. Reconnect to check the update outcome."));
            true
        };
        if updated && let Some(label) = announce {
            match &update.status {
                Status::Idle => {
                    let description = if method == "desktop-managed" {
                        format!("Desktop app relaunched on {target}.")
                    } else {
                        format!("Reconnected on t3@{target}.")
                    };
                    crate::shell::palette::toast(app, &format!("{label} updated"), Some(&description));
                }
                Status::Failed { message, .. } => crate::shell::palette::toast_error(app, &format!("{label} update failed"), Some(message)),
                Status::Running { .. } => {}
            }
        }
        changed |= updated;
        update.status != Status::Idle
    });
    app.ui.shell.lifecycle = lifecycle;
    app.ui.chat.server_update.0 = updates;
    changed
}

/// Moves the update of environment `key`'s server along with what `net` received, after what
/// [`State::relayed`] took from the active client.
pub fn advance(
    state: &mut State,
    net: &mut s5_net::Net,
    lifecycle: &mut crate::shell::lifecycle::Ui,
    key: &str,
    now: i64,
    relayed: (Vec<Value>, Option<s5_net::Reply>),
) -> bool {
    let primary = key == env::LOCAL;
    let (mut chunks, mut reply) = relayed;
    if let Step::Request(id, _) | Step::Commit(id, _) = state.step {
        chunks.extend(net.take_chunks(id));
        reply = reply.or_else(|| net.take_reply(id));
    }
    let (from, target) = match &state.status {
        Status::Running { from, target, .. } => (from.clone(), target.clone()),
        _ => return false,
    };
    let mut changed = false;
    match std::mem::take(&mut state.step) {
        Step::None => {}
        Step::Request(id, streaming) => {
            for event in chunks {
                changed = true;
                let (stage, result) = progress(&event);
                state.progressed |= s(&event, "type") == "progress";
                if let Some(result) = result {
                    state.terminal = Some(result.clone());
                }
                if let Some(stage) = stage {
                    set_stage(state, stage);
                }
            }
            match reply {
                None => state.step = Step::Request(id, streaming),
                Some(reply) => {
                    changed = true;
                    match resolve(&target, &state.method, streaming, state.progressed, state.terminal.as_ref(), &reply) {
                        Err(message) => fail(state, message),
                        Ok(result) => match Some(s(&result, "desktopUpdateToken").to_owned()).filter(|t| s(&result, "method") == "desktop-app" && !t.is_empty()) {
                            Some(token) => {
                                state.commits = 1;
                                state.step = Step::Commit(net.request("server.commitDesktopUpdate", json!({"requestId": token})), result);
                            }
                            None => resume(state, net, lifecycle, key, result, &from, now),
                        },
                    }
                }
            }
        }
        Step::Commit(id, result) => match reply {
            None => state.step = Step::Commit(id, result),
            Some(Err(cause)) if !transport_lost(&cause) => {
                changed = true;
                release(net, primary);
                fail(state, failure_message(&cause));
            }
            Some(_) => {
                changed = true;
                resume(state, net, lifecycle, key, result, &from, now);
            }
        },
        Step::Resume { result, deadline, mut disconnected, mut nudged } => {
            if now > deadline {
                release(net, primary);
                fail(state, format!("Could not confirm that the server resumed on t3@{target}. Reconnect to check the update outcome."));
                return true;
            }
            // nudgeReconnectDuringUpdateRestart: a restarting server refuses for a while.
            if matches!(net.state().conn, s5_net::Conn::Closed(_)) {
                disconnected = true;
                if now - nudged >= 1000 {
                    nudged = now;
                    net.reconnect();
                }
            } else if net.state().conn == s5_net::Conn::Connecting {
                disconnected = true;
            }
            for event in crate::shell::lifecycle::take(lifecycle, key) {
                match ready(&result, &event, disconnected) {
                    Ready::Skip => {}
                    Ready::Done => {
                        release(net, primary);
                        *state = State::default();
                        return true;
                    }
                    Ready::Failed(message) => {
                        release(net, primary);
                        fail(state, message);
                        return true;
                    }
                    Ready::Recommit if state.commits < MAX_COMMITS => {
                        state.commits += 1;
                        let token = s(&result, "desktopUpdateToken").to_owned();
                        state.step = Step::Commit(net.request("server.commitDesktopUpdate", json!({"requestId": token})), result);
                        return true;
                    }
                    Ready::Recommit => {
                        release(net, primary);
                        fail(state, "The desktop app resumed without installing the prepared update.".to_owned());
                        return true;
                    }
                }
            }
            state.step = Step::Resume { result, deadline, disconnected, nudged };
        }
    }
    changed
}

/// Ends the update's lifecycle subscription, unless it is the primary server's standing one.
fn release(net: &mut s5_net::Net, primary: bool) {
    if !primary {
        net.unwatch_resource(LIFECYCLE, json!({}));
    }
}

/// The update was accepted: wait for the server to come back on it.
fn resume(state: &mut State, net: &mut s5_net::Net, lifecycle: &mut crate::shell::lifecycle::Ui, key: &str, result: Value, from: &str, now: i64) {
    let target = s(&result, "targetVersion").to_owned();
    // A track switch's desktop host already on its newest build only saved the track.
    if s(&result, "method") == "desktop-app" && s(&result, "desktopUpdateToken").is_empty() && target == from {
        *state = State::default();
        return;
    }
    if let Status::Running { target: running, stage, .. } = &mut state.status {
        *running = target;
        *stage = Stage::Resuming;
    }
    net.watch_resource(LIFECYCLE, json!({}));
    // Events from before this point belong to the old server.
    if key != env::LOCAL {
        let _ = net.take_resource_events(LIFECYCLE, json!({}));
    }
    let _ = crate::shell::lifecycle::take(lifecycle, key);
    state.step = Step::Resume { result, deadline: now + RESUME_TIMEOUT_MS, disconnected: false, nudged: now };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lost() -> Result<Value, Value> {
        Err(json!({"_tag": "TransportError", "message": "connection lost; command outcome may be unknown"}))
    }

    #[test]
    fn an_update_timeout_releases_only_the_parked_servers_lifecycle_watch() {
        use crate::data::Source;
        let mut app = App::new();
        app.src = Source::Live(s5_net::Net::in_memory("http://local.test"));
        env::park(&mut app, "box", Source::Live(s5_net::Net::in_memory("http://box.test")));
        for key in [env::LOCAL, "box"] {
            let net = env::net_of(&mut app, key).unwrap();
            net.watch_resource(LIFECYCLE, json!({}));
            let status = Status::Running { stage: Stage::Resuming, from: "1.0.0".into(), target: "2.0.0".into() };
            app.ui.chat.server_update.0.insert(key.into(), State {
                status,
                step: Step::Resume { result: json!({"targetVersion": "2.0.0"}), deadline: app.now_ms - 1, disconnected: false, nudged: 0 },
                ..State::default()
            });
        }
        assert!(poll(&mut app));
        for (key, watching) in [(env::LOCAL, true), ("box", false)] {
            assert!(matches!(status_on(&app, key), Status::Failed { .. }));
            assert_eq!(env::net_of(&mut app, key).unwrap().watching(LIFECYCLE, json!({})), watching);
        }
    }

    #[test]
    fn a_parked_update_uses_its_own_connection_and_failure_dismissal() {
        use crate::data::Source;
        let mut app = App::new();
        let (mut local, local_sent) = s5_net::Net::in_memory_sent("http://local.test");
        let (mut remote, remote_sent) = s5_net::Net::in_memory_sent("http://box.test");
        local.state_mut().config = Some(json!({"environment": {"serverVersion": "1.0.0"}}));
        remote.state_mut().config = Some(json!({"environment": {
            "serverVersion": "1.1.0", "capabilities": {"serverSelfUpdateProgress": true, "serverSelfUpdate": "respawn"}
        }}));
        app.src = Source::Live(local);
        env::park(&mut app, "box", Source::Live(remote));
        start_on(&mut app, "box", "2.0.0", None);
        assert!(local_sent.requests().is_empty());
        let requests = remote_sent.requests();
        assert_eq!(requests[0].1, "server.updateServerWithProgress");
        assert!(matches!(status_on(&app, "box"), Status::Running { from, .. } if from == "1.1.0"));
        assert_eq!(status(&app), &Status::Idle);
        app.src.net().unwrap().put_reply(requests[0].0, Err(json!({"message": "download failed"})));
        assert!(poll(&mut app));
        assert!(matches!(status_on(&app, "box"), Status::Failed { .. }));
        dismiss(&mut app, "box");
        assert!(!dismissed(&app, env::LOCAL));
        assert!(dismissed(&app, "box"));
        start_on(&mut app, "box", "2.0.0", None);
        assert!(!dismissed(&app, "box"));
    }

    #[test]
    fn progress_events_move_the_stage() {
        assert_eq!(progress(&json!({"type": "progress", "stage": "installing"})).0, Some(Stage::Installing));
        let complete = json!({"type": "complete", "result": {"targetVersion": "2.0.0", "method": "respawn"}});
        assert_eq!(progress(&complete).0, Some(Stage::Resuming));
        let desktop = json!({"type": "complete", "result": {"targetVersion": "2.0.0", "method": "desktop-app", "desktopUpdateToken": "tok"}});
        assert_eq!(progress(&desktop).0, Some(Stage::Installing));
        assert_eq!(Stage::Installing.label(), "Downloading…");
        assert_eq!(Stage::Resuming.label(), "Restarting…");
    }

    #[test]
    fn a_dropped_transport_counts_only_as_a_restart_handoff() {
        let result = json!({"targetVersion": "2.0.0", "method": "respawn"});
        // The terminal event arrived before the socket went.
        assert_eq!(resolve("2.0.0", "respawn", true, true, Some(&result), &lost()), Ok(result.clone()));
        // Progress then loss on a host that restarts itself.
        assert_eq!(resolve("2.0.0", "boot-service", true, true, None, &lost()).unwrap()["method"], "boot-service");
        // No progress, or a desktop host, is a real failure.
        assert!(resolve("2.0.0", "boot-service", true, false, None, &lost()).is_err());
        assert!(resolve("2.0.0", "desktop-app", true, true, None, &lost()).is_err());
        assert_eq!(resolve("2.0.0", "respawn", true, true, None, &Ok(Value::Null)), Err("The t3@2.0.0 update ended before the server accepted the restart.".into()));
        // The unary request on older servers.
        assert_eq!(resolve("2.0.0", "respawn", false, false, None, &lost()).unwrap()["targetVersion"], "2.0.0");
        let refused = Err(json!([{"_tag": "Fail", "error": {"_tag": "ServerSelfUpdateError", "reason": "npm is offline"}}]));
        assert_eq!(resolve("2.0.0", "respawn", false, false, None, &refused), Err("Server update failed: npm is offline".into()));
    }

    #[test]
    fn only_the_restarted_server_finishes_the_update() {
        let ready_on = |version: &str, outcome: Value| json!({"type": "ready", "payload": {"environment": {"serverVersion": version}, "updateOutcome": outcome}});
        let plain = json!({"targetVersion": "2.0.0", "method": "respawn"});
        assert!(matches!(ready(&plain, &ready_on("1.0.0", Value::Null), false), Ready::Skip));
        assert!(matches!(ready(&plain, &json!({"type": "welcome"}), true), Ready::Skip));
        assert!(matches!(ready(&plain, &ready_on("2.0.0", Value::Null), false), Ready::Done));

        let tracked = json!({"targetVersion": "2.0.0", "method": "boot-service", "updateId": "u1"});
        let committed = json!({"id": "u1", "fromVersion": "1.0.0", "targetVersion": "2.0.0", "status": "committed"});
        assert!(matches!(ready(&tracked, &ready_on("1.0.0", json!({"id": "old"})), false), Ready::Skip));
        assert!(matches!(ready(&tracked, &ready_on("2.0.0", committed), false), Ready::Done));
        let rolled = json!({"id": "u1", "fromVersion": "1.0.0", "targetVersion": "2.0.0", "status": "rolled-back", "reason": "Health check failed"});
        assert!(matches!(ready(&tracked, &ready_on("1.0.0", rolled), false), Ready::Failed(m) if m == "Health check failed"));

        let desktop = json!({"targetVersion": "2.0.0", "method": "desktop-app", "desktopUpdateToken": "tok"});
        assert!(matches!(ready(&desktop, &ready_on("1.0.0", Value::Null), false), Ready::Skip));
        assert!(matches!(ready(&desktop, &ready_on("1.0.0", Value::Null), true), Ready::Recommit));
        assert!(matches!(ready(&desktop, &ready_on("2.0.0", Value::Null), true), Ready::Done));
    }
}
