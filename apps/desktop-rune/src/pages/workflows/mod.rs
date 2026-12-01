//! WorkflowsPage, WorkflowRunsView and WorkflowRunFeed for the selected environment.

mod definitions;
mod runs;
mod transcript;

use rune::{El, ScrollSpec, TextEdit, col, row, spacer, text};
use serde_json::{Value, json};

use crate::data::s as field;
use crate::kit::{self, Button};
use crate::settings::permissions;
use crate::theme::{self, T};
use crate::{App, Route};

const SUBSCRIBE: &str = "workflows.subscribe";
const COUNTS: &str = "workflows.counts";
const GET: &str = "workflows.get";

/// WorkflowsSearch: a run or file belongs to the environment that opened it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Location {
    environment: Option<String>,
    run: Option<String>,
    definitions: bool,
    file: Option<String>,
    transcript: Option<transcript::Target>,
}

#[derive(Default)]
pub struct Ui {
    watching: Option<String>,
    snapshot: Value,
    revision: u64,
    error: Option<String>,
    counts: Value,
    run: Read,
    about: Read,
    definitions: definitions::Ui,
    script: Read,
    script_path: Option<String>,
    writes: Vec<Write>,
    write_error: Option<(String, String)>,
    filter: Option<runs::Filter>,
    workflow: Option<String>,
    show_skipped: bool,
    menu: Option<&'static str>,
    reasons: std::collections::HashMap<(String, String, String, String), TextEdit>,
    reason_required: Option<(String, String, String, String)>,
}

#[derive(Default)]
struct Read {
    asked: Option<(String, Value, Value)>,
    pending: Option<(String, u64)>,
    result: Option<Result<Value, String>>,
}

impl Read {
    fn sync(&mut self, s: &mut App, method: &str, target: Option<(&str, Value, Value)>) -> bool {
        let mut changed = false;
        let target = target.map(|(env, input, revision)| (env.to_owned(), input, revision));
        let same_item =
            matches!((&self.asked, &target), (Some(a), Some(b)) if a.0 == b.0 && a.1 == b.1);
        if !same_item {
            changed |= self.result.take().is_some();
        }
        if let Some((env, id)) = &self.pending {
            if let Some(reply) = reply(s, env, *id) {
                self.pending = None;
                if same_item {
                    self.result =
                        Some(reply.map_err(|error| message(&error, "The request failed.")));
                    changed = true;
                }
            }
        }
        if self.pending.is_none() && self.asked != target {
            self.asked = target;
            if let Some((env, input, _)) = &self.asked {
                self.pending = crate::env::net_of(s, env)
                    .map(|net| (env.clone(), net.request(method, input.clone())));
            }
            changed = true;
        }
        changed
    }

    fn value(&self) -> Option<&Value> {
        self.result.as_ref()?.as_ref().ok()
    }

    fn error(&self) -> Option<&str> {
        self.result.as_ref()?.as_ref().err().map(String::as_str)
    }
}

struct Write {
    environment: String,
    id: u64,
    action: &'static str,
    input: Value,
}

fn ui(s: &mut App) -> &mut Ui {
    &mut s.ui.pages.workflows
}

pub fn supported(s: &App) -> bool {
    crate::env::keys(s).iter().any(|key| available(s, key))
}

fn enabled(s: &App, key: &str) -> bool {
    crate::env::source(s, key)
        .and_then(|src| src.state().config.as_ref())
        .is_some_and(|c| c["settings"]["workflowsEnabled"] == true)
}

fn connected(s: &App, key: &str) -> bool {
    crate::env::connected(s, key)
        || matches!(
            crate::env::source(s, key),
            Some(crate::data::Source::Fixture(_))
        )
}

fn available(s: &App, key: &str) -> bool {
    enabled(s, key) && connected(s, key)
}

fn environment(s: &App, location: &Location) -> Option<String> {
    location.environment.clone().or_else(|| {
        crate::env::keys(s)
            .into_iter()
            .find(|key| available(s, key))
    })
}

fn readable(s: &App, env: &str) -> bool {
    available(s, env) && permissions::can_on(s, env, "orchestration:read")
}

fn can_write(s: &App, env: &str, action: &str) -> bool {
    available(s, env)
        && permissions::required(action).is_some_and(|scope| permissions::can_on(s, env, scope))
}

fn location(s: &App) -> Option<&Location> {
    match s.frame_route() {
        Route::Workflows(location) => Some(location),
        _ => None,
    }
}

fn go(s: &mut App, location: Location) {
    crate::shell::sidebar::go(s, Route::Workflows(location));
}

fn select_run(s: &mut App, env: &str, run: Option<&str>) {
    s.navigate(Route::Workflows(Location {
        environment: Some(env.to_owned()),
        run: run.map(str::to_owned),
        ..Location::default()
    }));
}

fn select_environment(s: &mut App, env: &str) {
    ui(s).filter = None;
    ui(s).workflow = None;
    ui(s).show_skipped = false;
    ui(s).menu = None;
    ui(s).script_path = None;
    select_run(s, env, None);
}

fn payload() -> Value {
    json!({"changes": true})
}

fn stop_watch(s: &mut App) {
    if let Some(env) = ui(s).watching.take()
        && let Some(net) = crate::env::net_of(s, &env)
    {
        net.unwatch_resource(SUBSCRIBE, payload());
        net.unwatch_resource(COUNTS, json!({}));
    }
}

fn refresh_watch(s: &mut App, env: &str) -> bool {
    let Some(net) = crate::env::net_of(s, env) else {
        return false;
    };
    net.watch_resource(SUBSCRIBE, payload());
    net.watch_resource(COUNTS, json!({}));
    let frames = net.take_resource_events(SUBSCRIBE, payload());
    let counts = net.resource(COUNTS, json!({})).cloned();
    let u = ui(s);
    let mut changed = !frames.is_empty();
    for frame in frames {
        if let Some(error) = frame.get("error") {
            u.error = Some(message(error, "Could not load workflow runs."));
        } else {
            u.error = None;
            runs::apply(&mut u.snapshot, frame);
            u.revision += 1;
            u.reasons.retain(|(server, run, name, at), _| {
                server != env
                    || runs::questions(&u.snapshot, run)
                        .any(|q| q["name"] == name.as_str() && q["askedAt"] == at.as_str())
            });
        }
    }
    if let Some(counts) = counts.filter(|v| *v != u.counts) {
        u.counts = counts;
        changed = true;
    }
    changed
}

pub fn poll(s: &mut App) -> bool {
    let route = location(s).cloned();
    let chosen = route.as_ref().and_then(|route| environment(s, route));
    let want = chosen.filter(|env| readable(s, env));
    let mut changed = false;
    if want != ui(s).watching {
        stop_watch(s);
        let u = ui(s);
        u.watching = want.clone();
        u.snapshot = Value::Null;
        u.counts = Value::Null;
        u.error = None;
        changed = true;
    }
    if let Some(env) = &want {
        changed |= refresh_watch(s, env);
    }
    for write in std::mem::take(&mut ui(s).writes) {
        let Some(reply) = reply(s, &write.environment, write.id) else {
            ui(s).writes.push(write);
            continue;
        };
        changed = true;
        if let Err(error) = reply {
            let fallback = match write.action {
                "workflows.answer" => "Could not answer the question.",
                "workflows.resume" => "Could not resume the run.",
                _ => "Could not cancel the run.",
            };
            ui(s).write_error = Some((write.environment, message(&error, fallback)));
        }
    }
    let selected = route.as_ref().and_then(|route| route.run.as_deref());
    let mut read = std::mem::take(&mut ui(s).run);
    let target = want.as_deref().zip(selected).map(|(env, id)| {
        let u = &s.ui.pages.workflows;
        let ended = runs::run(&u.snapshot, id).filter(|run| !runs::active(run));
        let revision = ended
            .map(|run| run["updatedAt"].clone())
            .unwrap_or_else(|| json!(u.revision));
        (env, json!({"runId": id}), revision)
    });
    if !want.as_deref().is_some_and(|env| {
        matches!(
            crate::env::source(s, env),
            Some(crate::data::Source::Fixture(_))
        )
    }) {
        changed |= read.sync(s, GET, target);
    }
    ui(s).run = read;
    changed | definitions::poll(s, route.as_ref()) | transcript::poll(s) | poll_about(s)
}

fn reply(s: &mut App, env: &str, id: u64) -> Option<Result<Value, Value>> {
    super::pull_requests::take(s, env, id).or_else(|| {
        crate::env::source(s, env)
            .and_then(crate::data::Source::net_ref)
            .is_none()
            .then(|| Err(json!({"message": "The environment disconnected."})))
    })
}

fn message(error: &Value, fallback: &str) -> String {
    crate::shell::palette::error_message(error, fallback)
}

fn busy(u: &Ui, env: &str, action: &str, input: &Value) -> bool {
    u.writes.iter().any(|write| {
        write.environment == env
            && if action == "workflows.answer" {
                write.action == action
                    && write.input["runId"] == input["runId"]
                    && write.input["name"] == input["name"]
            } else {
                write.action != "workflows.answer" && write.input["runId"] == input["runId"]
            }
    })
}

fn write(s: &mut App, env: &str, action: &'static str, input: Value) {
    if !can_write(s, env, action) || busy(ui(s), env, action, &input) {
        return;
    }
    let Some(id) = crate::env::net_of(s, env).map(|net| net.request(action, input.clone())) else {
        return;
    };
    let u = ui(s);
    u.write_error = None;
    u.writes.push(Write {
        id,
        environment: env.to_owned(),
        action,
        input,
    });
}

fn button(label: impl Into<String>) -> Button {
    Button::new(label).size("sm").variant("outline")
}

fn note(label: impl Into<String>, t: &T) -> El {
    text(label)
        .font(theme::TEXT_SM)
        .color(t.c.muted_foreground)
        .wrap()
}

fn scroll(key: &str, body: El, t: &T) -> El {
    kit::scroll_area(
        key,
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(body),
        t,
    )
}

pub fn view(s: &App, location: &Location, width: f32, t: &T, overlays: &mut Vec<El>) -> El {
    let u = &s.ui.pages.workflows;
    let env = environment(s, location);
    let keys: Vec<_> = crate::env::keys(s)
        .into_iter()
        .filter(|key| available(s, key))
        .collect();
    let mut header = row()
        .w_full()
        .px(16.0)
        .h(46.0)
        .shrink()
        .gap(8.0)
        .center_y()
        .child(
            text("Workflows")
                .font(theme::SM_MEDIUM)
                .color(t.c.foreground),
        )
        .child(spacer());
    if keys.len() > 1 || !keys.is_empty() && !env.as_ref().is_some_and(|env| keys.contains(env)) {
        let picker = keys.iter().fold(
            kit::Select::new("workflow-environment", &keys)
                .current(env.as_deref())
                .placeholder("Environment")
                .size("sm")
                .width(160.0),
            |picker, key| picker.option_name(key, crate::env::label(s, key)),
        );
        header = header.child(
            picker
                .open(u.menu == Some("environment"))
                .on_toggle(|s: &mut App| toggle_menu(s, "environment"))
                .on_close(|s: &mut App| ui(s).menu = None)
                .on_choose(|s: &mut App, key, _| select_environment(s, key))
                .build(&kit::theme(t), overlays),
        );
    }
    if let Some(env) = &env {
        if location.definitions {
            let mut next = location.clone();
            next.definitions = false;
            next.file = None;
            header = header.child(
                button("Runs")
                    .on_press(move |s| go(s, next.clone()))
                    .build(t),
            );
        } else if available(s, env) {
            let mut next = location.clone();
            next.environment = Some(env.clone());
            next.definitions = true;
            header = header.child(
                button("Definitions")
                    .icon(&crate::icons::FILE_CODE_CORNER)
                    .on_press(move |s| go(s, next.clone()))
                    .build(t),
            );
        }
    }
    let body = match env.as_deref() {
        Some(env) if location.definitions => definitions::view(s, env, location, t),
        Some(env) if !connected(s, env) => {
            empty(format!("{} is not connected", crate::env::label(s, env)), t)
        }
        Some(env) if !enabled(s, env) => empty("Workflows are off on this environment.", t),
        Some(env) if !permissions::can_on(s, env, "orchestration:read") => {
            empty("Workflow runs need permission to read threads.", t)
        }
        Some(env) => runs::view(s, env, location, width, t, overlays),
        None if crate::env::keys(s).iter().any(|env| connected(s, env)) => {
            empty("Turn on Workflows in Labs to see runs.", t)
        }
        None => empty("Connect an environment to see its workflow runs.", t),
    };
    col()
        .key("main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(t.c.background)
        .child(header)
        .child(kit::separator(t))
        .child(body)
}

fn toggle_menu(s: &mut App, key: &'static str) {
    let menu = &mut ui(s).menu;
    *menu = (*menu != Some(key)).then_some(key);
}

fn empty(label: impl Into<String>, t: &T) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .padding(16.0)
        .child(note(label, t))
}

pub fn scene(s: &mut App) {
    crate::scene_clock(s);
    if let crate::data::Source::Fixture(state) = &mut s.src {
        state.config.get_or_insert_with(|| json!({}))["settings"]["workflowsEnabled"] = json!(true);
    }
    let env = s.ui.env.active.clone();
    s.route = Route::Workflows(Location {
        environment: Some(env.clone()),
        run: Some("review-301".into()),
        ..Location::default()
    });
    let u = ui(s);
    u.watching = Some(env);
    u.snapshot = json!({
        "workflows": [{"name": "issue-triage"}],
        "runs": [
            {"runId": "review-301", "title": "Review issue #301", "workflow": "issue-triage", "status": "waiting", "startedAt": "2026-11-28T14:30:00Z", "version": 2},
            {"runId": "review-300", "title": "Review issue #300", "workflow": "issue-triage", "status": "running", "startedAt": "2026-11-28T13:30:00Z", "version": 2}
        ],
        "questions": [{
            "runId": "review-301", "name": "publish", "askedAt": "2026-11-28T14:31:00Z",
            "request": {"title": "Publish the triage summary?", "choices": ["Publish", "Skip"],
                "choiceDetails": [{"value": "Skip", "requireReason": true}],
                "data": {"body": "The summary is ready to post on issue #301."}}
        }]
    });
    u.counts = json!({"needsYou": 1, "active": 2});
    u.run.result = Some(Ok(json!({"steps": [
        {"name": "Read the issue", "kind": "step", "status": "completed"},
        {"name": "Draft a summary", "kind": "agent", "status": "completed", "said": "The issue has enough information to reproduce the problem."}
    ]})));
}

pub fn definition_scene(s: &mut App) {
    definitions::scene(s);
}

pub(crate) use transcript::scene as transcript_scene;
pub(crate) use transcript::watch_target as transcript_target;

/// WorkflowsAbout on the focused pull request summary.
fn poll_about(s: &mut App) -> bool {
    let target = super::pr_detail::workflow_subject(s).filter(|(env, _)| readable(s, env));
    let mut read = std::mem::take(&mut ui(s).about);
    let changed = read.sync(
        s,
        "workflows.about",
        target
            .as_ref()
            .map(|(env, payload)| (env.as_str(), payload.clone(), Value::Null)),
    );
    ui(s).about = read;
    changed
}

pub(super) fn about(s: &App, t: &T) -> Option<El> {
    let (env, payload) = super::pr_detail::workflow_subject(s)?;
    if !readable(s, &env) {
        return None;
    }
    let read = &s.ui.pages.workflows.about;
    if !read
        .asked
        .as_ref()
        .is_some_and(|(key, input, _)| key == &env && input == &payload)
    {
        return None;
    }
    let found = read.value()?;
    let runs = runs::values(found, "runs");
    if runs.is_empty() {
        return None;
    }
    let mut body = col()
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(4.0)
        .child(note("Workflow runs", t));
    for run in runs {
        let location = Location {
            environment: Some(env.clone()),
            run: Some(field(run, "runId").to_owned()),
            ..Location::default()
        };
        body = body.child(
            button(field(run, "title"))
                .variant("ghost")
                .icon(&crate::icons::WORKFLOW)
                .on_press(move |s| go(s, location.clone()))
                .build(t),
        );
    }
    Some(body)
}

pub(crate) fn from_step(s: &App, origin: &Value, t: &T) -> Option<El> {
    let id = origin["environmentId"].as_str()?;
    let env = crate::env::keys(s)
        .into_iter()
        .find(|key| crate::env::environment_id(s, key).as_deref() == Some(id))?;
    let location = Location {
        environment: Some(env),
        run: Some(origin["runId"].as_str()?.to_owned()),
        ..Location::default()
    };
    let title = format!("{} · {}", field(origin, "workflow"), field(origin, "step"));
    Some(
        button(title)
            .variant("ghost")
            .icon(&crate::icons::WORKFLOW)
            .on_press(move |s| go(s, location.clone()))
            .build(t)
            .help("Open workflow run"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Source;

    #[test]
    fn run_actions_stay_with_their_server_and_require_its_scope() {
        let mut s = App::new();
        let (mut net, sent) = s5_net::Net::in_memory_sent("http://remote.test");
        net.state_mut().conn = s5_net::Conn::Open;
        net.state_mut().shell_ready = true;
        net.state_mut().config = Some(json!({"settings": {"workflowsEnabled": true}}));
        crate::env::park(&mut s, "remote", Source::Live(net));
        let input = json!({"runId": "run-1"});
        let location = Location {
            environment: Some("remote".into()),
            run: Some("run-1".into()),
            ..Location::default()
        };
        assert_eq!(environment(&s, &location).as_deref(), Some("remote"));
        permissions::set_session(
            &mut s,
            "remote",
            json!({"authenticated": true, "permissions": ["orchestration:read"]}),
        );
        write(&mut s, "remote", "workflows.resume", input.clone());
        assert!(sent.requests().is_empty());
        permissions::set_session(
            &mut s,
            "remote",
            json!({"authenticated": true, "permissions": ["orchestration:operate"]}),
        );
        write(&mut s, "remote", "workflows.resume", input.clone());
        write(&mut s, "remote", "workflows.cancel", input.clone());
        let requests = sent.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1, "workflows.resume");
        assert_eq!(requests[0].2, input);
    }
}
