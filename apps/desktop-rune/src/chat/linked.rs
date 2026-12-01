//! LinkedThreadPage: reads a peer's transcript through the environment that holds its link.

use std::collections::{HashMap, HashSet};

use rune::{Cx, El, ScrollSpec, Tx, col, row, text};
use serde_json::{Value, json};

use super::timeline::{
    markdown,
    rows::{self, Row},
};
use crate::{
    App, Route, data, env, kit,
    settings::permissions,
    theme::{self, T},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub via: String,
    pub environment: String,
    pub thread: String,
}

impl Target {
    fn input(&self) -> Value {
        json!({"environmentId": self.environment, "threadId": self.thread})
    }
}

#[derive(Default)]
pub struct Ui {
    live: Option<(Target, u64)>,
    names: Option<(Target, Route, u64)>,
    pair: Option<u64>,
    pairing: bool,
    history: Option<(u64, u64, String)>,
    history_failed: bool,
    label: Option<(Target, String)>,
    expanded: HashSet<String>,
    items: HashMap<String, Item>,
    abandoned: Vec<u64>,
    scene: Option<s5_net::LinkedThreadView>,
}

enum Item {
    Loading(u64),
    Loaded(Value),
    Failed,
}

pub fn key(app: &App, id: &str) -> String {
    if env::local_id(app).as_deref() == Some(id) {
        env::LOCAL.into()
    } else {
        id.to_owned()
    }
}

fn direct(app: &App, target: &Target) -> Option<String> {
    let owner = key(app, &target.environment);
    (owner == target.via || env::connected(app, &owner)).then_some(owner)
}

fn open_direct(app: &mut App, owner: &str, thread: &str) {
    env::adopt(app, thread, owner);
    crate::shell::sidebar::open_environment_thread(app, owner, thread);
}

fn read(app: &mut App, target: Target, name: Option<String>) {
    app.ui.chat.linked.label = name.map(|name| (target.clone(), name));
    crate::shell::sidebar::go(app, Route::LinkedThread(target));
}

/// Opens a scoped thread link. Names are readable with the same scope as the transcript.
pub fn open(app: &mut App, via: &str, environment: &str, thread: &str) {
    if thread.is_empty() {
        return;
    }
    let target = Target {
        via: via.to_owned(),
        environment: environment.to_owned(),
        thread: thread.to_owned(),
    };
    if let Some(owner) = direct(app, &target) {
        open_direct(app, &owner, thread);
    } else if can_read_through(app, via)
        && let Some(net) = env::net_of(app, via)
    {
        let id = net.request("peerLinks.names", json!({}));
        let started = app.route.clone();
        if let Some((_, _, previous)) = app.ui.chat.linked.names.replace((target, started, id)) {
            app.ui.chat.linked.abandoned.push(previous);
        }
    } else {
        open_saved(app, &target);
    }
}

/// A delegated thread includes its own peer target, even before a names query answers.
pub fn open_reported(app: &mut App, environment: &str, thread: &str, label: &str) {
    let via = via(app).to_owned();
    let target = Target {
        via,
        environment: environment.to_owned(),
        thread: thread.to_owned(),
    };
    if let Some(owner) = direct(app, &target) {
        open_direct(app, &owner, thread);
    } else if can_read_through(app, &target.via) {
        read(app, target, (!label.is_empty()).then(|| label.to_owned()));
    } else {
        open_saved(app, &target);
    }
}

pub fn can_read_through(app: &App, via: &str) -> bool {
    offers(app, via) && permissions::can_on(app, via, "orchestration:read")
}

fn open_saved(app: &mut App, target: &Target) {
    let owner = key(app, &target.environment);
    if env::keys(app).contains(&owner) {
        open_direct(app, &owner, &target.thread);
    } else {
        crate::shell::palette::toast_error(
            app,
            "Thread not found",
            Some("No connection or link to its environment is available."),
        );
    }
}

/// Server capabilities and Labs setting apply to the environment holding the link.
pub(crate) fn offers(app: &App, via: &str) -> bool {
    env::source(app, via)
        .and_then(|src| src.state().config.as_ref())
        .is_some_and(|c| {
            c["environment"]["capabilities"]["peerLinks"] == true
                && c["settings"]["linkedEnvironmentsEnabled"] == true
        })
}

pub fn via(app: &App) -> &str {
    match app.frame_route() {
        Route::LinkedThread(target) => &target.via,
        _ => &app.ui.env.active,
    }
}

pub fn owner(app: &App) -> String {
    match app.frame_route() {
        Route::LinkedThread(target) => target.environment.clone(),
        _ => env::environment_id(app, &app.ui.env.active)
            .unwrap_or_else(|| app.ui.env.active.clone()),
    }
}

fn take(app: &mut App, via: &str, id: u64) -> Option<s5_net::Reply> {
    // env::drain hands replies from parked environments to the active client.
    app.src
        .net()
        .and_then(|net| net.take_reply(id))
        .or_else(|| env::net_of(app, via).and_then(|net| net.take_reply(id)))
}

fn view_of<'a>(app: &'a App, target: &Target) -> Option<&'a s5_net::LinkedThreadView> {
    if let Some(scene) = &app.ui.chat.linked.scene {
        return Some(scene);
    }
    let (watched, id) = app.ui.chat.linked.live.as_ref()?;
    if watched != target {
        return None;
    }
    env::source(app, &target.via)?.net_ref()?.linked_thread(*id)
}

/// Replaces the read-only route without adding it to navigation history.
fn upgrade(app: &mut App) -> bool {
    let Route::LinkedThread(target) = &app.route else {
        return false;
    };
    let Some(owner) = direct(app, target) else {
        return false;
    };
    let thread = target.thread.clone();
    env::adopt(app, &thread, &owner);
    app.navigate_in(Route::Thread(thread), Some(&owner));
    true
}

fn stop(app: &mut App) {
    if let Some((target, watch)) = app.ui.chat.linked.live.take()
        && let Some(net) = env::net_of(app, &target.via)
    {
        net.unwatch_linked_thread(watch);
    }
    let ui = &mut app.ui.chat.linked;
    ui.abandoned.extend(ui.pair.take());
    ui.abandoned.extend(ui.history.take().map(|(id, ..)| id));
    ui.abandoned
        .extend(ui.items.drain().filter_map(|(_, item)| match item {
            Item::Loading(id) => Some(id),
            _ => None,
        }));
    ui.pairing = false;
    ui.history_failed = false;
    ui.expanded.clear();
}

pub fn route_changed(app: &mut App) {
    if let Some((_, _, id)) = app.ui.chat.linked.names.take() {
        app.ui.chat.linked.abandoned.push(id);
    }
}

pub fn poll(app: &mut App) -> bool {
    let pending = app.ui.chat.linked.names.clone();
    let mut changed = false;
    if let Some((target, started, id)) = pending
        && let Some(result) = take(app, &target.via, id)
    {
        app.ui.chat.linked.names = None;
        if app.route == started {
            let name = result.ok().and_then(|result| {
                rows::array(&result, "links")
                    .iter()
                    .find(|link| link["environmentId"] == target.environment)
                    .map(|link| data::s(link, "label").to_owned())
            });
            if let Some(owner) = direct(app, &target) {
                open_direct(app, &owner, &target.thread);
            } else if name.is_some() {
                read(app, target, name);
            } else {
                open_saved(app, &target);
            }
        }
        changed = true;
    }
    if let Some(net) = app.src.net() {
        app.ui
            .chat
            .linked
            .abandoned
            .retain(|id| net.take_reply(*id).is_none());
    }

    changed |= upgrade(app);
    let target = match app.frame_route() {
        Route::LinkedThread(target) => Some(target.clone()),
        _ => None,
    };
    let watching = app.ui.chat.linked.live.as_ref().map(|(target, _)| target);
    if watching.is_some() && watching != target.as_ref() {
        stop(app);
        changed = true;
    }
    let Some(target) = target else { return changed };
    if app.ui.chat.linked.scene.is_some() {
        return changed;
    }
    let allowed =
        offers(app, &target.via) && permissions::can_on(app, &target.via, "orchestration:read");
    if !allowed {
        if app.ui.chat.linked.live.is_some() {
            stop(app);
            return true;
        }
        return changed;
    }
    if view_of(app, &target).is_none() {
        stop(app);
        if let Some(net) = env::net_of(app, &target.via) {
            let watch = net.watch_linked_thread(&target.environment, &target.thread);
            app.ui.chat.linked.live = Some((target.clone(), watch));
            changed = true;
        }
    }
    if let Some((id, window, cursor)) = app.ui.chat.linked.history.clone()
        && let Some(result) = take(app, &target.via, id)
    {
        app.ui.chat.linked.history = None;
        let watch = app.ui.chat.linked.live.as_ref().map(|(_, id)| *id);
        let applied = match (result, watch) {
            (Ok(page), Some(watch)) => env::net_of(app, &target.via)
                .and_then(|net| net.merge_linked_history(watch, window, &cursor, &page)),
            (Err(_), _) if view_of(app, &target).is_some_and(|view| view.window == window) => {
                Some(false)
            }
            _ => None,
        };
        app.ui.chat.linked.history_failed = applied == Some(false);
        changed = true;
    }
    let pending_items: Vec<_> = app
        .ui
        .chat
        .linked
        .items
        .iter()
        .filter_map(|(key, item)| {
            if let Item::Loading(id) = item {
                Some((key.clone(), *id))
            } else {
                None
            }
        })
        .collect();
    for (key, id) in pending_items {
        if let Some(result) = take(app, &target.via, id) {
            let item = match result {
                Ok(v) if v["item"].is_object() => Item::Loaded(v["item"].clone()),
                _ => Item::Failed,
            };
            app.ui.chat.linked.items.insert(key, item);
            changed = true;
        }
    }
    changed | poll_pair(app, &target)
}

fn earlier(app: &mut App, target: &Target, anchor: Option<String>, tx: &mut Tx) {
    if app.ui.chat.linked.history.is_some() {
        return;
    }
    let Some(view) = view_of(app, target).filter(|view| view.thread.synchronized) else {
        return;
    };
    let Some(cursor) = view.thread.history_cursor.clone() else {
        return;
    };
    let window = view.window;
    let mut input = target.input();
    input["cursor"] = json!(cursor);
    if let Some(net) = env::net_of(app, &target.via) {
        let id = net.request("peerLinks.threadHistoryPage", input);
        app.ui.chat.linked.history = Some((id, window, cursor));
        app.ui.chat.linked.history_failed = false;
        if let Some(anchor) = anchor {
            tx.keep_on_screen(anchor);
        }
    }
}

fn connect(app: &mut App, target: &Target) {
    if app.ui.chat.linked.pair.is_some() || env::pairing(app) {
        return;
    }
    if can_read_through(app, &target.via)
        && permissions::can_on(app, &target.via, "access:write")
        && let Some(net) = env::net_of(app, &target.via)
    {
        app.ui.chat.linked.pair = Some(net.request(
            "peerLinks.pairClient",
            json!({"environmentId": target.environment}),
        ));
    } else {
        crate::settings::add_linked_environment(app, None);
    }
}

fn poll_pair(app: &mut App, target: &Target) -> bool {
    if let Some(id) = app.ui.chat.linked.pair
        && let Some(reply) = take(app, &target.via, id)
    {
        app.ui.chat.linked.pair = None;
        if app.route != Route::LinkedThread(target.clone()) {
            return true;
        }
        if let Ok(result) = reply
            && result["environmentId"] == target.environment
        {
            let urls: Vec<String> = rows::array(&result, "urls")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if result["type"] == "credential"
                && let Some(code) = result["credential"].as_str()
            {
                app.ui.chat.linked.pairing =
                    env::pair_peer(app, &target.environment, urls, code.to_owned());
            } else if app.route == Route::LinkedThread(target.clone()) {
                crate::settings::add_linked_environment(app, urls.first().map(String::as_str));
            }
        } else if app.route == Route::LinkedThread(target.clone()) {
            crate::settings::add_linked_environment(app, None);
        }
        return true;
    }
    if app.ui.chat.linked.pairing && !env::pairing(app) {
        app.ui.chat.linked.pairing = false;
        if app.ui.env.error.is_some() && !env::keys(app).contains(&key(app, &target.environment)) {
            crate::shell::palette::toast_error(
                app,
                "Could not connect to the linked environment",
                Some("Check its connection or add it from Settings → Connections."),
            );
        }
        return true;
    }
    false
}

fn message(text_value: impl Into<String>, t: &T) -> El {
    text(text_value.into())
        .font(theme::TEXT_SM)
        .color(t.c.muted_foreground)
        .wrap()
}

pub fn view(app: &App, cx: &mut Cx<App>, t: &T, target: &Target) -> El {
    let view = view_of(app, target);
    let saved_name = env::label(app, &key(app, &target.environment));
    let name = if saved_name.is_empty() {
        app.ui
            .chat
            .linked
            .label
            .as_ref()
            .filter(|(named, _)| named == target)
            .map_or("a linked environment", |(_, name)| name.as_str())
    } else {
        &saved_name
    };
    let title = view
        .and_then(|v| v.thread.projection["thread"]["title"].as_str())
        .unwrap_or("Linked thread");
    let via = env::label(app, &target.via);
    let paired = app.ui.chat.linked.pair.is_some() || app.ui.chat.linked.pairing;
    let proj = view.map(|v| &v.thread.projection).filter(|v| v.is_object());
    let status = if let Some(error) = view.and_then(|v| v.error.as_ref()) {
        error["message"]
            .as_str()
            .unwrap_or("The linked environment stopped serving this thread.")
    } else if !offers(app, &target.via) {
        "Linked environments is unavailable on the reading environment."
    } else if matches!(
        permissions::access_on(app, &target.via, "orchestration:read"),
        Some(Err(_))
    ) {
        "This connection cannot read threads through the reading environment."
    } else if proj.is_none() {
        "Loading linked thread…"
    } else if view.is_some_and(|v| !v.thread.synchronized) {
        "Waiting for the linked thread to reconnect…"
    } else {
        ""
    };
    let width = cx.layout_with("main", |r| r[2]).unwrap_or(900.0);
    let lane = super::details::lane_max(width, 0.0, true, t.chat_w);
    let mut stack = col().w(lane.width).gap(10.0).py(20.0).virtualize(100.0);
    if let Some(p) = proj {
        let derived = rows::derive(p, rows::Visibility::of(app));
        let keys = super::timeline::row_keys(&derived);
        if view.is_some_and(|v| v.thread.history_cursor.is_some() && v.thread.synchronized) {
            let (target, anchor) = (target.clone(), keys.first().cloned());
            let busy = app.ui.chat.linked.history.is_some();
            let label = if busy {
                "Loading earlier turns…"
            } else if app.ui.chat.linked.history_failed {
                "Retry loading earlier turns"
            } else {
                "Load earlier turns"
            };
            stack = stack.child(
                kit::Button::new(label)
                    .variant("outline")
                    .size("xs")
                    .disabled(busy)
                    .build(t)
                    .on_press_tx(move |app: &mut App, tx| {
                        earlier(app, &target, anchor.clone(), tx)
                    }),
            );
        }
        for (entry, key) in derived.into_iter().zip(keys) {
            if let Some(body) = timeline_row(app, target, entry, p, t) {
                stack = stack.child(col().key(key).w_full().child(body));
            }
        }
    }
    let retry = view.is_some_and(|v| v.error.is_some());
    col()
        .key("main")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(t.c.background)
        .child(
            row()
                .key("topbar")
                .w_full()
                .h(theme::layout::TOPBAR_H)
                .px(20.0)
                .gap(8.0)
                .center_y()
                .window_drag()
                .child(
                    kit::Button::new("Back")
                        .variant("ghost")
                        .size("xs")
                        .on_press(|app: &mut App| {
                            if app.ui.shell.sidebar.back.is_empty() {
                                app.navigate(Route::Home { project_id: None });
                            } else {
                                crate::shell::sidebar::go_back(app);
                            }
                        })
                        .build(t),
                )
                .child(
                    text(title.to_owned())
                        .font(theme::SM_MEDIUM)
                        .color(t.c.foreground)
                        .truncate(),
                ),
        )
        .children((!status.is_empty()).then(|| {
            row()
                .w_full()
                .px(20.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .child(message(status, t))
                .children(retry.then(|| {
                    kit::Button::new("Retry")
                        .variant("outline")
                        .size("xs")
                        .on_press(stop)
                        .build(t)
                }))
        }))
        .child(
            col()
                .key(format!(
                    "linked-timeline-{}-{}-{}",
                    target.via, target.environment, target.thread
                ))
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .pl(lane.left)
                .scroll(ScrollSpec { stick_bottom: true })
                .child(stack),
        )
        .child(
            row()
                .w_full()
                .gap(12.0)
                .px(20.0)
                .py(10.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(message(format!("Read only · On {name} via {via}"), t)),
                )
                .child(
                    kit::Button::new(if paired {
                        "Connecting…"
                    } else {
                        "Connect to environment"
                    })
                    .variant("outline")
                    .size("sm")
                    .disabled(paired)
                    .on_press({
                        let target = target.clone();
                        move |app: &mut App| connect(app, &target)
                    })
                    .build(t),
                ),
        )
}

fn toggle(app: &mut App, key: &str) {
    let expanded = &mut app.ui.chat.linked.expanded;
    if !expanded.remove(key) {
        expanded.insert(key.to_owned());
    }
}

fn timeline_row(
    app: &App,
    target: &Target,
    entry: Row<'_>,
    projection: &Value,
    t: &T,
) -> Option<El> {
    let (id, label, items) = match entry {
        Row::User(item) => {
            return Some(
                row().w_full().justify_end().child(
                    col()
                        .max_w(640.0)
                        .padding(12.0)
                        .radius(16.0)
                        .fill(t.c.message_surface)
                        .child(markdown::user(
                            app,
                            data::s(item, "text"),
                            &markdown_key(target, item),
                            t,
                            None,
                        )),
                ),
            );
        }
        Row::Assistant(item) => {
            let said = data::s(item, "text");
            let words = if said.is_empty() && item["streaming"] != true {
                "(empty response)"
            } else {
                said
            };
            return Some(markdown::view(app, words, &markdown_key(target, item), t));
        }
        Row::Item(item) => return Some(item_view(app, target, item, projection, t)),
        Row::Working { start, compacting, .. } => {
            return Some(message(rows::working_label(start, compacting, app.now_ms), t));
        }
        Row::Thinking { .. } => return Some(message("Thinking…", t)),
        Row::Request { request, item } => {
            return Some(message(
                item.map_or_else(
                    || {
                        (if request["kind"] == "user_input" {
                            "Input requested"
                        } else {
                            "Approval requested"
                        })
                        .to_owned()
                    },
                    |item| rows::entry_label(item, None),
                ),
                t,
            ));
        }
        Row::Work { id, label, items } => (id, label, items),
        Row::Tools { id, items } => (id, format!("{} tool calls", items.len()), items),
        Row::Attempt { id, items } => (id, "Superseded attempt".into(), items),
        Row::Subagents { id, items } => (id, format!("{} subagents", items.len()), items),
        Row::Meta { .. } => return None,
    };
    let open = app.ui.chat.linked.expanded.contains(&id);
    Some(
        col()
            .w_full()
            .gap(4.0)
            .child(
                kit::Button::new(label)
                    .variant("ghost")
                    .size("xs")
                    .on_press(move |app: &mut App| toggle(app, &id))
                    .build(t),
            )
            .children(open.then(|| {
                col().w_full().pl(12.0).gap(4.0).children(
                    items
                        .into_iter()
                        .map(|item| item_view(app, target, item, projection, t)),
                )
            })),
    )
}

fn item_view(app: &App, target: &Target, item: &Value, projection: &Value, t: &T) -> El {
    let id = data::s(item, "id");
    if data::s(item, "type") == "assistant_message" {
        return markdown::view(app, data::s(item, "text"), &markdown_key(target, item), t);
    }
    let projected = rows::array(projection, "visibleTurnItems")
        .iter()
        .find(|v| v["item"]["id"] == id);
    let source = projected
        .and_then(|v| v["sourceItemId"].as_str())
        .unwrap_or(id);
    let thread = projected
        .and_then(|v| v["sourceThreadId"].as_str())
        .unwrap_or(&target.thread);
    let revision = item["updatedAt"].as_str().unwrap_or_default();
    let cache = format!("{thread}/{source}/{revision}");
    let open = app.ui.chat.linked.expanded.contains(&cache);
    let loaded = app.ui.chat.linked.items.get(&cache);
    let label = rows::entry_label(item, None);
    let (via, environment, thread, source, revision) = (
        target.via.clone(),
        target.environment.clone(),
        thread.to_owned(),
        source.to_owned(),
        revision.to_owned(),
    );
    let control = kit::Button::new(label).variant("ghost").size("xs").on_press(move |app: &mut App| {
        if !app.ui.chat.linked.expanded.contains(&cache) || matches!(app.ui.chat.linked.items.get(&cache), Some(Item::Failed)) {
            app.ui.chat.linked.expanded.insert(cache.clone());
            if !matches!(app.ui.chat.linked.items.get(&cache), Some(Item::Loading(_) | Item::Loaded(_)))
                && let Some(net) = env::net_of(app, &via)
            {
                let id = net.request("peerLinks.threadItem", json!({"environmentId":environment,"threadId":thread,"itemId":source,"revision":revision}));
                app.ui.chat.linked.items.insert(cache.clone(), Item::Loading(id));
            }
        } else {
            toggle(app, &cache);
        }
    }).build(t);
    col().w_full().child(control).children(open.then(|| {
        let body = match loaded {
            Some(Item::Loading(_)) => "Loading item…".into(),
            Some(Item::Failed) => "Could not load item. Select it to retry.".into(),
            Some(Item::Loaded(full)) => item_text(full),
            None => item_text(item),
        };
        col()
            .w_full()
            .pl(12.0)
            .child(message(body, t).selectable(true))
    }))
}

fn markdown_key(target: &Target, item: &Value) -> String {
    format!(
        "peer:{}:{}:{}",
        target.environment,
        target.thread,
        data::s(item, "id")
    )
}

fn item_text(item: &Value) -> String {
    [
        "command",
        "summary",
        "text",
        "message",
        "output",
        "result",
        "aggregatedOutput",
    ]
    .into_iter()
    .filter_map(|field| match &item[field] {
        Value::Null => None,
        Value::String(value) => (!value.is_empty()).then(|| value.clone()),
        value => Some(serde_json::to_string_pretty(value).unwrap_or_default()),
    })
    .collect::<Vec<_>>()
    .join("\n\n")
}

pub const SCENES: &[(&str, fn(&mut App))] = &[("linked-thread", |app| {
    let target = Target {
        via: env::LOCAL.into(),
        environment: "peer".into(),
        thread: "peer-thread".into(),
    };
    let mut view = s5_net::LinkedThreadView::default();
    view.thread.projection = json!({
        "thread": {"id": "peer-thread", "title": "Investigate the upload retry"},
        "visibleTurnItems": [
            {"position": 0, "item": {"id": "question", "type": "user_message", "text": "Why does the upload retry twice?"}},
            {"position": 1, "item": {"id": "answer", "type": "assistant_message", "text": "The client retries after a **timeout**, even when the first request reached the server."}}
        ]
    });
    view.thread.synchronized = true;
    view.thread.history_cursor = Some("earlier".into());
    app.ui.chat.linked.scene = Some(view);
    app.ui.chat.linked.label = Some((target.clone(), "Studio".into()));
    if let crate::data::Source::Fixture(state) = &mut app.src {
        state.config = Some(
            json!({"environment":{"capabilities":{"peerLinks":true}},"settings":{"linkedEnvironmentsEnabled":true}}),
        );
    }
    app.navigate(Route::LinkedThread(target));
})];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scoped_link_uses_names_then_releases_its_peer_subscription_on_back() {
        let mut app = App::new();
        let (mut net, sent) = s5_net::Net::in_memory_sent("http://via.test");
        net.state_mut().config = Some(json!({
            "environment": {"environmentId":"via", "capabilities":{"peerLinks":true}},
            "settings": {"linkedEnvironmentsEnabled":true}
        }));
        app.src = data::Source::Live(net);
        permissions::set_session(
            &mut app,
            env::LOCAL,
            json!({
                "authenticated":true, "permissions":["orchestration:read"]
            }),
        );
        let initial = app.route.clone();
        open(&mut app, env::LOCAL, "peer", "thread");
        let net = app.src.net().unwrap();
        let (id, method, _) = sent.requests().into_iter().last().unwrap();
        assert_eq!(method, "peerLinks.names");
        net.put_reply(
            id,
            Ok(json!({"links":[{"environmentId":"peer","label":"Studio"}]})),
        );
        assert!(poll(&mut app));
        assert_eq!(
            app.route,
            Route::LinkedThread(Target {
                via: env::LOCAL.into(),
                environment: "peer".into(),
                thread: "thread".into()
            })
        );
        let (_, watch) = app.ui.chat.linked.live.as_ref().unwrap();
        let watch = *watch;
        assert!(app.src.net_ref().unwrap().linked_thread(watch).is_some());
        crate::shell::sidebar::go_back(&mut app);
        assert!(poll(&mut app));
        assert_eq!(app.route, initial);
        assert!(app.src.net_ref().unwrap().linked_thread(watch).is_none());
    }

    #[test]
    fn a_linked_route_upgrades_to_the_owner_even_without_a_shell_row() {
        let mut app = App::new();
        let target = Target {
            via: env::LOCAL.into(),
            environment: "owner".into(),
            thread: "unlisted".into(),
        };
        app.navigate(Route::LinkedThread(target.clone()));
        assert!(!upgrade(&mut app));
        assert_eq!(app.route, Route::LinkedThread(target));
        let mut state = data::empty_state();
        state.conn = s5_net::Conn::Open;
        state.shell_ready = true;
        env::park(&mut app, "owner", data::Source::Fixture(state));
        assert!(upgrade(&mut app));
        assert_eq!(app.route, Route::Thread("unlisted".into()));
        assert_eq!(app.ui.env.active, "owner");
        assert_eq!(env::owner(&app, "unlisted"), "owner");
        assert!(!upgrade(&mut app));
    }
}
