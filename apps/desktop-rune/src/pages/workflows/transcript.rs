//! WorkflowThreadPane: watch a workflow step beside its run or open its full thread.

use super::*;

const SCRIPT: &str = "orchestration.getWorkflowScript";

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Target {
    env: String,
    id: String,
}

pub(super) fn target(s: &App, via: &str, thread: &Value) -> Option<Target> {
    let id = thread["threadId"].as_str()?.to_owned();
    let env = match thread["environmentId"].as_str() {
        Some(target) => crate::env::keys(s)
            .into_iter()
            .find(|key| crate::env::environment_id(s, key).as_deref() == Some(target))?,
        None => via.to_owned(),
    };
    Some(Target { env, id })
}

pub(super) fn can_read(s: &App, target: &Target) -> bool {
    connected(s, &target.env) && permissions::can_on(s, &target.env, "orchestration:read")
}

pub(super) fn show(s: &mut App, target: Target) {
    let Some(mut location) = location(s).cloned() else {
        return;
    };
    if location.transcript.as_ref() == Some(&target) {
        location.transcript = None;
    } else {
        location.transcript = Some(target);
    }
    ui(s).script_path = None;
    s.navigate(Route::Workflows(location));
}

pub(crate) fn watch_target(s: &App) -> Option<(String, String)> {
    let location = location(s)?;
    if location.definitions || !environment(s, location).is_some_and(|env| readable(s, &env)) {
        return None;
    }
    let target = location
        .transcript
        .as_ref()
        .filter(|target| can_read(s, target))?;
    Some((target.env.clone(), target.id.clone()))
}

pub(super) fn poll(s: &mut App) -> bool {
    let target = watch_target(s);
    let path = ui(s).script_path.clone();
    let mut read = std::mem::take(&mut ui(s).script);
    let changed = read.sync(
        s,
        SCRIPT,
        target
            .as_ref()
            .zip(path.as_deref())
            .map(|((env, id), path)| {
                (
                    env.as_str(),
                    json!({"threadId": id, "scriptPath": path}),
                    Value::Null,
                )
            }),
    );
    ui(s).script = read;
    changed
}

pub(super) fn view(s: &App, target: &Target, t: &T) -> El {
    let source = crate::env::source(s, &target.env).map(crate::data::Source::state);
    let shell = source.and_then(|state| {
        state
            .threads
            .iter()
            .chain(&state.archived)
            .find(|thread| thread["id"] == target.id)
    });
    let title = shell.map_or("Agent transcript", |thread| field(thread, "title"));
    let close = target.clone();
    let full = target.clone();
    let can_read = can_read(s, target);
    let head = row()
        .w_full()
        .h(42.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .child(
            text(title.to_owned())
                .font(theme::SM_MEDIUM)
                .color(t.c.foreground)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            button("Open thread")
                .disabled(!can_read)
                .on_press(move |s| {
                    crate::shell::sidebar::open_environment_thread(s, &full.env, &full.id)
                })
                .build(t),
        )
        .child(
            kit::icon_button(&crate::icons::X, "Close transcript")
                .size("icon-xs")
                .on_press(move |s| show(s, close.clone()))
                .build(t),
        );
    let pane = col()
        .w(360.0)
        .max_w(420.0)
        .shrink()
        .min_w(240.0)
        .min_h(0.0)
        .child(head)
        .child(kit::separator(t));
    if !can_read {
        return pane.child(empty("This transcript is unavailable.", t));
    }
    let Some(projection) = source
        .and_then(|state| state.thread_views.get(&target.id))
        .map(|view| &view.projection)
        .filter(|p| !p.is_null())
    else {
        return pane.child(empty("Loading the thread…", t));
    };
    let u = &s.ui.pages.workflows;
    let paths: Vec<_> = runs::values(projection, "subagents")
        .iter()
        .filter_map(|agent| agent["workflow"]["runHandles"]["scriptPath"].as_str())
        .collect();
    let mut body = col().w_full().padding(10.0).gap(10.0);
    for path in paths {
        let path = path.to_owned();
        let shown = u.script_path.as_deref() == Some(path.as_str());
        body = body.child(
            button(if shown {
                "Hide workflow script"
            } else {
                "Read workflow script"
            })
            .on_press(move |s: &mut App| ui(s).script_path = (!shown).then(|| path.clone()))
            .build(t),
        );
    }
    if u.script_path.is_some() {
        body = match u.script.value() {
            Some(script) => body
                .children(
                    (script["truncated"] == true).then(|| note("Script preview truncated.", t)),
                )
                .child(
                    text(field(script, "contents").to_owned())
                        .font(theme::MONO_SM)
                        .color(t.c.foreground)
                        .wrap()
                        .selectable(true),
                ),
            None => body.child(note(
                u.script.error().unwrap_or("Loading workflow script…"),
                t,
            )),
        };
    }
    body = body.child(crate::chat::timeline::workflow_transcript(
        s,
        &target.env,
        &target.id,
        projection,
        t,
    ));
    pane.child(scroll("workflow-transcript", body, t))
}

pub(crate) fn scene(s: &mut App) {
    super::scene(s);
    let env = s.ui.env.active.clone();
    let id = "scene-workflow-step";
    if let Route::Workflows(location) = &mut s.route {
        location.transcript = Some(Target { env, id: id.into() });
    }
    if let crate::data::Source::Fixture(state) = &mut s.src {
        state.thread_views.insert(id.into(), s5_net::ThreadView {
            projection: json!({
                "turnItems": [
                    {"id": "prompt", "type": "user_message", "ordinal": 0, "text": "Review the issue for missing reproduction details."},
                    {"id": "reply", "type": "assistant_message", "ordinal": 1, "text": "The issue includes the expected and actual results for both platforms."}
                ]
            }),
            synchronized: true,
            ..Default::default()
        });
    }
}
