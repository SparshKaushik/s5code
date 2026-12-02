pub mod actions;
pub mod attachments;
pub mod chip;
mod changed;
pub mod error_banner;
pub mod find;
pub(crate) mod markdown;

pub(crate) mod language_icons;
pub mod plan;
pub mod question;
pub mod queue;
pub(crate) mod subagent;
pub mod requests;
pub(super) mod rows;
mod scenes;
mod feedback;
pub mod mcp_sign_in;
mod secret;
pub mod banners;
mod child_approvals;
mod link;
pub(crate) mod worktree_setup;
pub(super) mod background_setup;
mod inspector;
mod history;
pub(crate) mod md_links;
mod math;
mod inline;
mod announcer;
pub(crate) use announcer::announced_run;
pub(crate) mod citation;
pub mod media;
mod work;
mod lifecycle;
pub mod now;
pub mod pending;
mod minimap;
mod listing;

use crate::data::s;
use crate::theme::{self, AlphaMul, T};
use crate::{App, icons};
use rows::{Row, array};
use rune::{Cx, El, GrowthSpec, ScrollSpec, col, el, icon, row, text};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

pub use announcer::view as announcer;
pub use minimap::view as minimap;
pub use scenes::SCENES;

#[derive(Default)]
pub struct Ui {
    assets: attachments::Assets,
    math: math::Native,
    announcer: announcer::State,
    follow: Follow,
    /// A side chat pane's own follow state, so its scrolling leaves the chat's alone.
    side_follow: Follow,
    secrets: secret::State,
    /// The HTML preview span of the lane being drawn (`Lane::html`).
    html_span: std::cell::Cell<[f32; 2]>,
    feedback: feedback::State,
    mcp_sign_in: mcp_sign_in::State,
    links: link::State,
    banners: banners::State,
    worktree: worktree_setup::State,
    inspector: inspector::State,
    history: history::State,
    md_links: md_links::State,
    /// A settled text selection in a reply, which the Cite toolbar quotes.
    quote: Option<citation::Quote>,
    /// The sent chip whose details are open: message id and context id.
    pub chip: Option<(String, String)>,
    /// The system's reduced-motion setting, read each frame for the activity shimmer.
    reduced_motion: std::cell::Cell<bool>,
    /// The table whose copy menu is open: its button's key and its Markdown.
    table_menu: Option<(String, String)>,
    /// The Mermaid source drawn expanded over the chat.
    diagram: Option<String>,
    pub diff_target: Option<Value>,
    responding: HashMap<String, (String, u64, &'static str)>,
    response_errors: HashMap<String, String>,
    pub expanded: HashSet<String>,
    pub question_index: HashMap<String, usize>,
    pub wrapped: HashSet<String>,
    /// Typed answers to pending questions, by `request/question`.
    pub custom_answers: HashMap<String, rune::TextEdit>,
    pub answers: HashMap<String, HashMap<String, Vec<String>>>,
    /// Questions whose panel is folded to its header, by `request/question`.
    pub collapsed_questions: HashSet<String>,
    /// A picked single choice waiting to move on: request, question index, due time.
    pub auto_advance: Option<(String, usize, i64)>,
    /// The text a copy button last copied, and when.
    copied: Option<(String, i64)>,
    pub find: find::Find,
    pub actions: actions::State,
    pub plan: plan::State,
    pub errors: error_banner::State,
    minimap: minimap::State,
    pending: pending::State,
}

/// Each row's key in the virtual list, from its id so rows paged in above keep theirs; a
/// repeated id takes a suffix. Find scrolls to marks inside a row by this key.
pub(super) fn row_keys(rows: &[Row]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    rows.iter()
        .map(|row| {
            let key = row_key_base(row);
            let n = seen.entry(key.clone()).or_default();
            *n += 1;
            if *n == 1 { key } else { format!("{key}-{n}") }
        })
        .collect()
}

/// A row's key before `row_keys` numbers repeats.
pub(super) fn row_key_base(row: &Row) -> String {
    let id = match row {
        Row::User(item) | Row::Assistant(item) | Row::Item(item) => s(item, "id"),
        Row::Working { id, .. }
        | Row::Work { id, .. }
        | Row::Tools { id, .. }
        | Row::Thinking { id, .. }
        | Row::Attempt { id, .. }
        | Row::Subagents { id, .. }
        | Row::Meta { id, .. } => id.as_str(),
        Row::Request { request, .. } => s(request, "id"),
    };
    format!("timeline-row-{id}")
}

fn toggle(app: &mut App, id: &str) {
    if !app.ui.chat.timeline.expanded.remove(id) {
        app.ui.chat.timeline.expanded.insert(id.to_owned());
    }
}

/// ScrollToEndButton's show state, set from the list's scroll offset without a view run: its
/// opacity, and an offset that moves it out of reach of the pointer while hidden.
struct Follow {
    opacity: rune::Live<f32>,
    offset: rune::Live<[f32; 2]>,
}

impl Default for Follow {
    fn default() -> Self {
        Follow { opacity: rune::Live::new(0.0), offset: rune::Live::new(HIDDEN) }
    }
}

const HIDDEN: [f32; 2] = [0.0, 100_000.0];

/// How far above the end the list must be before the button offers to go back.
const AWAY: f32 = 96.0;

/// The floating "Scroll to end" button, over the timeline just above the composer.
pub fn scroll_to_end(app: &App, cx: &mut Cx<App>, t: &T, lane: &crate::chat::details::Lane) -> Option<El> {
    let crate::Route::Thread(thread) = app.frame_route() else { return None };
    if is_empty(app, thread) || app.ui.chat.timeline.find.open {
        return None;
    }
    let composer_h = cx.layout_with("composer-lane", |r| r[3].round()).unwrap_or(112.0);
    let bottom = crate::chat::composer::BOTTOM + composer_h + 10.0 + banners::stack_h(cx);
    Some(end_button(app, t, lane, thread, &app.ui.chat.timeline.follow, bottom).key("timeline-scroll-to-end"))
}

/// The side chat pane's own "Scroll to end", over its timeline above its composer, following
/// that list's scrolling alone.
pub fn side_scroll_to_end(app: &App, cx: &mut Cx<App>, t: &T, lane: &crate::chat::details::Lane, side: &str) -> Option<El> {
    if is_empty(app, side) || !in_side_pane(app, side) {
        return None;
    }
    let composer_h = cx.layout_with(crate::chat::composer::SIDE_LANE, |r| r[3].round()).unwrap_or(112.0);
    let bottom = crate::chat::composer::BOTTOM + composer_h + 10.0;
    Some(end_button(app, t, lane, side, &app.ui.chat.timeline.side_follow, bottom).key("side-timeline-scroll-to-end"))
}

/// ScrollToEndButton for `thread`'s list, `bottom` points above the pane's foot.
fn end_button(app: &App, t: &T, lane: &crate::chat::details::Lane, thread: &str, follow: &Follow, bottom: f32) -> El {
    let list = format!("timeline-{thread}");
    // The summary names what waits at the end, out of view while the button shows.
    let queued = app.state().thread_views.get(thread).map_or(0, |v| queue::workflow(&v.projection).queued.len());
    let mut button = crate::kit::button::Button::new("Scroll to end")
        .variant("glass")
        .size("xs")
        .icon(&icons::CHEVRON_DOWN)
        .build(t)
        .on_press_tx(move |_: &mut App, tx| tx.scroll_to_bottom_instant(list.clone()));
    if queued > 0 {
        button = button
            .label(format!("Scroll to end, {queued} queued"))
            .child(text(format!("· {queued} queued")).font(theme::XS_MEDIUM).color(t.c.muted_foreground).a11y_hidden());
    }
    row()
        .pin(Some(lane.left), None, None, Some(bottom))
        .w(lane.width)
        .justify_center()
        .live_opacity(&follow.opacity)
        .live_offset(&follow.offset)
        .child(button)
}

/// `shouldCollapseUserMessage`: over 600 visible characters or 8 lines.
fn collapses(visible: &str) -> bool {
    !visible.trim().is_empty() && (visible.chars().count() > 600 || visible.split('\n').count() > 8)
}

/// How long a copy button shows its check (ANCHORED_COPY_TOAST_TIMEOUT_MS).
const COPIED_MS: i64 = 1000;

fn copied(app: &App, content: &str) -> bool {
    app.ui.chat.timeline.copied.as_ref().is_some_and(|(c, at)| c == content && crate::data::now_ms() - at < COPIED_MS)
}

/// MessageCopyButton: `label` ("Copy message", "Copy code", ...) is its tooltip until it copies.
pub(super) fn copy_button(app: &App, content: &str, t: &T, label: &str) -> El {
    copy_control(copied(app, content), content, t, label)
}

/// [`copy_button`] reading Copied once `done`, for views built without the app.
pub(super) fn copy_control(done: bool, content: &str, t: &T, label: &str) -> El {
    let label = if done { "Copied".to_owned() } else { label.to_owned() };
    let content = content.to_owned();
    row()
        .size(24.0, 24.0)
        .center()
        .child(if done { icon(&icons::CHECK, 12.0).color(t.c.primary) } else { icon(&icons::COPY, 12.0).color(t.c.muted_foreground) })
        .radius(4.0)
        .hover(t.c.muted)
        .focusable(true)
        .role("button")
        .label(label.clone())
        .help(label)
        .on_press_tx(move |app: &mut App, tx| {
            tx.copy(content.clone());
            app.ui.chat.timeline.copied = Some((content.clone(), crate::data::now_ms()));
            tx.wake_after(std::time::Duration::from_millis(COPIED_MS as u64));
        })
}

/// The open thread's working directory: its worktree, else its project's root.
pub(super) fn workspace_root(app: &App) -> Option<String> {
    let crate::Route::Thread(id) = app.frame_route() else { return None };
    let state = app.state();
    let thread = state.thread_row(id)?;
    if let Some(path) = thread["worktreePath"].as_str().filter(|p| !p.is_empty()) {
        return Some(path.to_owned());
    }
    let project = state.project_row(s(thread, "projectId"))?;
    project["workspaceRoot"].as_str().map(str::to_owned)
}

/// The T3 wordmark (shell brand) centred in a square box, as web's square-sized T3Wordmark draws.
static T3_MARK: rune::Icon = rune::Icon { name: "t3-mark", view: 94.3941, body: "<path d=\"M 17.92 74.717 V 29.277 H 0 V 18.717 H 48.8 V 29.277 H 30.88 V 74.717 H 17.92 Z M 71.194 75.677 C 67.301 75.677 63.434 75.17 59.594 74.157 C 55.754 73.09 52.501 71.597 49.834 69.677 L 54.874 59.757 C 57.008 61.304 59.488 62.53 62.314 63.437 C 65.141 64.344 67.994 64.797 70.874 64.797 C 74.128 64.797 76.688 64.157 78.554 62.877 C 80.421 61.597 81.354 59.837 81.354 57.597 C 81.354 55.464 80.528 53.784 78.874 52.557 C 77.221 51.33 74.554 50.717 70.874 50.717 H 64.954 V 42.157 L 80.554 24.477 L 81.994 29.117 H 52.634 V 18.717 H 91.834 V 27.117 L 76.314 44.797 L 69.754 41.037 H 73.514 C 80.394 41.037 85.594 42.584 89.114 45.677 C 92.634 48.77 94.394 52.744 94.394 57.597 C 94.394 60.744 93.568 63.704 91.914 66.477 C 90.261 69.197 87.728 71.41 84.314 73.117 C 80.901 74.824 76.528 75.677 71.194 75.677 Z\" fill=\"currentColor\"/>" };

/// What pressing a divider does, with its accessible name and tooltip.
type Action = (String, Box<dyn Fn(&mut App)>);

fn open_thread_action(label: &str, thread: &str) -> Action {
    let thread = thread.to_owned();
    (label.to_owned(), Box::new(move |app: &mut App| crate::shell::sidebar::open_thread(app, &thread)) as Box<dyn Fn(&mut App)>)
}

/// TimelineSystemDivider: rules either side of an icon, a medium label and an inline detail;
/// with an action the middle is a pill button named by it.
fn divider(t: &T, glyph: Option<&'static rune::Icon>, label: String, color: rune::Color, detail: Option<El>, action: Option<Action>) -> El {
    let rule = || el().grow(1.0).h(1.0).fill(t.c.border.alpha_mul(0.7));
    let middle = row()
        .gap(6.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .py(4.0)
        .radius(theme::radius::FULL)
        .children(glyph.map(|g| icon(g, 12.0).color(color)))
        .child(text(label).font(theme::weight(theme::TEXT_2XS, theme::MEDIUM)).color(color))
        .children(detail);
    let middle = match action {
        Some((name, press)) => middle
            .px(10.0)
            .border(1.0, t.c.border.alpha_mul(0.7))
            .fill(t.c.background)
            .hover(t.c.accent)
            .focusable(true)
            .role("button")
            .cursor(rune::Cursor::Pointer)
            .label(name.clone())
            .help(name)
            .on_press(move |app: &mut App| press(app)),
        None => middle.px(8.0).flex_wrap().justify_center(),
    };
    row().w_full().gap(8.0).py(8.0).center_y().child(rule()).child(middle).child(rule())
}

/// A divider's detail: "· {detail}", dimmed, at most 320 wide.
fn divider_detail(detail: String, color: rune::Color, wrap: bool) -> El {
    let detail = text(format!("·\u{a0}{detail}")).font(theme::TEXT_2XS).color(color.alpha_mul(0.7)).max_w(320.0).min_w(0.0);
    if wrap { detail.wrap() } else { detail.truncate() }
}

/// The open thread's projection.
fn route_projection(app: &App) -> Option<&Value> {
    let crate::Route::Thread(id) = app.frame_route() else { return None };
    app.state().thread_views.get(id).map(|v| &v.projection)
}

/// ContextCompactionTimelineRow: the compaction between rules, its token counts around an arrow
/// and a failure's reason after it.
fn compaction_view(app: &App, item: &Value, t: &T) -> El {
    let items = route_projection(app).map(lifecycle::items).unwrap_or_default();
    let (title, idle) = lifecycle::compaction_context(&items, item);
    let words = lifecycle::compaction_text(item, title.as_deref(), idle);
    let failed = s(item, "status") == "failed";
    let failure = Some(s(item, "summary").trim()).filter(|f| failed && !f.is_empty());
    let color = if failed { t.c.destructive } else { t.c.muted_foreground };
    let line = if failed { t.c.destructive.alpha_mul(0.3) } else { t.c.border.alpha_mul(0.7) };
    let rule = || el().grow(1.0).h(1.0).fill(line);
    let mut content = row()
        .gap(6.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .child(icon(if failed { &icons::CIRCLE_ALERT } else { &icons::MINIMIZE_2 }, 12.0).color(color));
    let spoken = match words {
        lifecycle::CompactionText::Plain(label) => {
            // ContextCompactionTimelineRow's `active`: the compaction still running.
            let shown = if s(item, "status") == "running" { work::shimmer(app, label.clone(), color, theme::TEXT_XS, t) } else { text(label.clone()).color(color).font(theme::TEXT_XS) };
            content = content.child(shown);
            label
        }
        lifecycle::CompactionText::Tokens { lead, before, after } => {
            content = content
                .child(text(format!("{lead} {before}")).font(theme::TEXT_XS).color(color))
                .child(icon(&icons::ARROW_RIGHT, 12.0).color(color))
                .child(text(format!("{after} tokens")).font(theme::TEXT_XS).color(color));
            format!("{lead} {before} → {after} tokens")
        }
    };
    if let Some(failure) = failure {
        content = content.child(text(format!("· {failure}")).font(theme::TEXT_XS).color(color.alpha_mul(0.8)).truncate().shrink().min_w(0.0));
    }
    let spoken = match failure {
        Some(failure) => format!("{spoken}: {failure}"),
        None => spoken,
    };
    row().w_full().gap(12.0).py(4.0).center_y().label(spoken).child(rule()).child(content).child(rule())
}

/// HandoffRow: "Context handoff" with the providers it left, an arrow, and the one it reached.
fn handoff_view(app: &App, item: &Value, t: &T) -> El {
    let runs = route_projection(app).map_or(&[][..], |p| array(p, "runs"));
    let (from, to) = lifecycle::handoff_endpoints(item, runs);
    handoff_row(app, &from, &to, s(item, "status") == "failed", false, t)
}

/// The handoff the next send will make, at the end of the timeline (ChatView's pendingHandoff):
/// the composer's model when its provider is usable, else the thread's.
fn pending_handoff_view(app: &App, thread: &str, t: &T) -> Option<El> {
    let view = app.state().thread_views.get(thread)?;
    let providers = crate::chat::composer::providers(app);
    let selection = crate::chat::composer::selection(app);
    let usable = selection.as_ref().is_some_and(|(i, _)| {
        providers.iter().any(|p| s(p, "instanceId") == i.as_str() && p["enabled"] == true && p["availability"] != "unavailable")
    });
    let selection = selection.filter(|_| usable);
    let (from, to) = lifecycle::pending_handoff(&view.projection, selection.as_ref().map(|(i, m)| (i.as_str(), m.as_str())), providers)?;
    Some(handoff_row(app, &[from], &to, false, true, t))
}

fn handoff_row(app: &App, from: &[(String, String)], to: &(String, String), failed: bool, pending: bool, t: &T) -> El {
    let providers = crate::chat::composer::providers(app);
    let color = if failed { t.c.destructive } else { t.c.muted_foreground };
    let endpoint = |(instance, model): &(String, String)| {
        let driver = providers.iter().find(|p| s(p, "instanceId") == instance.as_str()).map_or(instance.as_str(), |p| s(p, "driver"));
        row()
            .gap(6.0)
            .center_y()
            .min_w(0.0)
            .child(crate::chat::composer::provider_icon(t, driver, 12.0))
            .child(text(lifecycle::endpoint_label(providers, instance, model)).font(theme::weight(theme::TEXT_2XS, theme::MEDIUM)).color(color).truncate())
    };
    let mut detail = row().gap(6.0).center_y().flex_wrap().justify_center().min_w(0.0);
    for (index, from_endpoint) in from.iter().enumerate() {
        detail = detail.child(endpoint(from_endpoint));
        if index + 1 < from.len() {
            detail = detail.child(text(",").font(theme::TEXT_2XS).color(color));
        }
    }
    if !from.is_empty() {
        detail = detail.child(icon(&icons::ARROW_RIGHT, 12.0).color(color));
    }
    detail = detail.child(endpoint(to));
    let label = if pending { "Context handoff pending" } else { "Context handoff" };
    divider(t, Some(&icons::ARROW_RIGHT_LEFT), label.into(), color, Some(detail), None)
}

/// The divider above a thread that another one started (MessagesTimeline's parentThreadLink):
/// a side chat's source, a subagent's parent, or the thread that delegated it.
fn parent_divider(app: &App, thread_id: &str, t: &T) -> Option<El> {
    let threads = &app.state().threads;
    let thread = threads.iter().find(|r| s(r, "id") == thread_id)?;
    let title_of = |id: &str| threads.iter().find(|r| s(r, "id") == id).map(|r| s(r, "title").to_owned()).filter(|t| !t.is_empty());
    let muted = t.c.muted_foreground;
    let lineage = &thread["lineage"];
    let parent = s(lineage, "parentThreadId");
    if !parent.is_empty() && (lineage["sideChat"] == true || s(lineage, "relationshipToParent") == "subagent") {
        let side = lineage["sideChat"] == true;
        let title = title_of(parent).unwrap_or_else(|| "Parent thread".to_owned());
        return Some(divider(
            t,
            Some(if side { &icons::MESSAGES_SQUARE } else { &icons::BOT }),
            (if side { "Context from" } else { "Subagent of" }).to_owned(),
            muted,
            Some(divider_detail(title, muted, false)),
            Some(open_thread_action("Open parent thread", parent)),
        ));
    }
    let from = &thread["delegatedFrom"];
    let parent = s(from, "threadId");
    if parent.is_empty() {
        return None;
    }
    let env = s(from, "environmentId");
    let key = if crate::env::local_id(app).as_deref() == Some(env) { crate::env::LOCAL.to_owned() } else { env.to_owned() };
    let place = Some(crate::env::label(app, &key))
        .filter(|l| !l.is_empty())
        .or_else(|| thread["linkOrigin"]["label"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let title = title_of(parent).unwrap_or_else(|| s(from, "title").to_owned());
    let detail = if place.is_empty() { title } else { format!("{title} on {place}") };
    let action = (crate::env::connected(app, &key) || crate::chat::linked::can_read_through(app, crate::chat::linked::via(app))).then(|| {
        let (parent, env) = (parent.to_owned(), env.to_owned());
        (
            "Open parent thread".to_owned(),
            Box::new(move |app: &mut App| crate::chat::linked::open_reported(app, &env, &parent, &place)) as Box<dyn Fn(&mut App)>,
        )
    });
    Some(divider(t, Some(&icons::BOT), "Subagent of".into(), muted, Some(divider_detail(detail, muted, false)), action))
}

/// The usage-limit row's words: "Usage limit reached." and, when the provider said, when to retry
/// in this machine's zone.
fn usage_limit_label(app: &App, reset_at: &str) -> String {
    if reset_at.is_empty() {
        return "Usage limit reached.".to_owned();
    }
    let time = actions::upcoming(reset_at, app.now_ms, crate::data::Zone::Local, actions::hour12(app));
    format!("Usage limit reached. Retry after {time} ({}).", actions::zone_name())
}

/// A provider error, notice or retry in the timeline (TimelineWorkEntryRow): a failed error
/// leads with its label in bold and its message on its own line.
fn notice_view(app: &App, item: &Value, t: &T) -> El {
    let kind = s(item, "type");
    let failed_error = kind == "error" && s(item, "status") == "failed";
    let usage = kind == "error" && s(&item["failure"], "class") == "usage_limit";
    let (label, detail) = if kind == "error" {
        lifecycle::provider_error(item)
    } else {
        (s(item, "message").to_owned(), String::new())
    };
    let (label, detail) = if failed_error && usage {
        (usage_limit_label(app, s(&item["failure"], "resetAt")), String::new())
    } else if failed_error {
        (label, s(&item["failure"], "message").to_owned())
    } else {
        (label, detail)
    };
    let warning = kind == "system_notice" || (usage && s(item, "status") != "completed");
    let danger = !warning && (failed_error || (kind == "error" && item["retry"].is_null()));
    let color = if warning {
        t.c.warning
    } else if danger {
        t.c.destructive
    } else {
        t.c.muted_foreground
    };
    let strong = warning || danger;
    let head = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(icon(&icons::CIRCLE_ALERT, 16.0).color(color))
        .child(
            text(label)
                .font(if strong { theme::SM_MEDIUM } else { theme::TEXT_SM })
                .color(if strong { color } else { t.c.foreground.alpha_mul(0.8) })
                .selectable(true)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children(mcp_sign_in::action(
            app,
            item,
            match app.frame_route() {
                crate::Route::Thread(id) => id.as_str(),
                _ => "",
            },
            t,
        ))
        .children(actions::item_stamp(app, item, t));
    col()
        .w_full()
        .px(4.0)
        .py(4.0)
        .gap(4.0)
        .child(head)
        .children((!detail.trim().is_empty()).then(|| {
            text(detail).font(theme::TEXT_SM.lh(22.75)).color(t.c.foreground.alpha_mul(0.8)).selectable(true).wrap().ml(28.0)
        }))
        .children(worktree_setup::retry_button(app, item, t).map(|b| row().ml(28.0).pb(4.0).child(b)))
}

/// The turn items a row draws.
fn row_items<'a>(row: &Row<'a>) -> Vec<&'a Value> {
    match row {
        Row::Work { items, .. } | Row::Tools { items, .. } | Row::Attempt { items, .. } | Row::Subagents { items, .. } => items.clone(),
        Row::Item(item) | Row::User(item) | Row::Assistant(item) => vec![*item],
        Row::Request { item, .. } => item.iter().copied().collect(),
        _ => vec![],
    }
}

fn item_view(app: &App, item: &Value, t: &T) -> El {
    let kind = s(item, "type");
    let id = s(item, "id").to_owned();
    let expanded = app.ui.chat.timeline.expanded.contains(&id);
    if let Some(page) = crate::chat::details::html_render::row_view(app, item, t) {
        let [offset, width] = app.ui.chat.timeline.html_span.get();
        return if width > 0.0 { col().w(width).ml(offset).child(page) } else { page };
    }
    if let Some(frame) = crate::panel::mcp_app::row_view(app, item, t) {
        return frame;
    }
    if kind == "assistant_message" {
        // The same inset as a top-level assistant row.
        return col().w_full().px(4.0).child(markdown::view(app, s(item, "text"), &id, t));
    }
    if kind == "compaction" {
        return compaction_view(app, item, t);
    }
    // V2LifecycleRow.
    if kind == "run_interrupt_result" {
        let muted = t.c.muted_foreground;
        let detail = Some(s(item, "message").to_owned()).filter(|m| !m.is_empty()).map(|m| divider_detail(m, muted, true));
        return divider(t, Some(&icons::CIRCLE_STOP), "Run interrupted".into(), muted, detail, None);
    }
    if kind == "fork" {
        let from_run = s(&item["source"], "type") == "run";
        let (label, action, target) = if from_run {
            ("Forked from conversation", "Open source conversation", s(&item["source"], "threadId"))
        } else {
            ("Conversation fork", "Open fork", s(item, "targetThreadId"))
        };
        let open = (!target.is_empty()).then(|| {
            let target = target.to_owned();
            (action.to_owned(), Box::new(move |app: &mut App| app.navigate(crate::Route::Thread(target.clone()))) as Box<dyn Fn(&mut App)>)
        });
        return divider(t, Some(&icons::GIT_FORK), label.into(), t.c.muted_foreground, None, open);
    }
    if kind == "handoff" {
        return handoff_view(app, item, t);
    }
    if kind == "link_request" {
        let thread = match app.frame_route() {
            crate::Route::Thread(id) => id.as_str(),
            _ => "",
        };
        return link::view(app, item, thread, t);
    }
    if matches!(kind, "error" | "system_notice") {
        return notice_view(app, item, t);
    }
    if kind == "thread_created" {
        let title = s(item, "title");
        let target = s(item, "targetThreadId").to_owned();
        let name = if title.is_empty() { "created thread" } else { title };
        return row()
            .w_full()
            .gap(8.0)
            .py(4.0)
            .px(4.0)
            .center_y()
            .child(icon(&T3_MARK, 16.0).color(t.c.icon_muted))
            .child(
                text(if title.is_empty() { "Created thread".to_owned() } else { format!("Created thread · {title}") })
                    .font(theme::TEXT_SM)
                    .color(t.c.muted_foreground)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .children((!target.is_empty()).then(|| {
                inline_button("Open chat", false, t)
                    .label(format!("Open {name}"))
                    .on_press(move |app: &mut App| crate::shell::sidebar::open_thread(app, &target))
            }));
    }
    if kind == "feedback_request" {
        let thread = match app.frame_route() {
            crate::Route::Thread(id) => id.as_str(),
            _ => "",
        };
        return feedback::view(app, item, thread, t);
    }
    if kind == "secret_request" {
        let thread = match app.frame_route() {
            crate::Route::Thread(id) => id.as_str(),
            _ => "",
        };
        return secret::view(app, item, thread, t);
    }
    if kind == "proposed_plan" {
        return plan::card(app, item, t);
    }
    if kind == "subagent" {
        return subagent::view(app, item, t);
    }
    // A subagent's notice reads as its task's card once the task is known.
    if kind == "notification"
        && let Some(card) = subagent::notification(app, item, t)
    {
        return card;
    }
    let glyph = match kind {
        // workEntryIconName: a notification's icon names its source.
        "notification" if s(item, "outcome") == "failed" => &icons::CIRCLE_ALERT,
        "notification" => match s(&item["source"], "kind") {
            "subagent" | "delegated_task" => &icons::BOT,
            "command" => &icons::TERMINAL,
            "monitor" => &icons::EYE,
            "system" => &T3_MARK,
            _ => &icons::ZAP,
        },
        _ => work::entry_icon(item),
    };
    let head_key = format!("item-head-{id}");
    let root = workspace_root(app);
    let path_label = rows::workspace_path(s(item, "fileName"), root.as_deref());
    let todo = kind == "todo_list";
    let title = work::entry_title(item, root.as_deref(), expanded);
    // canExpandProjectedItem: an empty reasoning block has nothing to open.
    let opens = kind != "reasoning" || !s(item, "text").trim().is_empty();
    // failedToolIconClassName: a failed tool call tints its icon and says so to screen readers.
    let failed = s(item, "status") == "failed" && kind != "notification";
    let glyph_color = if failed { t.c.destructive.alpha_mul(0.4) } else { t.c.icon_muted };
    let spoken = if failed { format!("{title}, tool call failed") } else { title.clone() };
    // workLogEntryIsToolLike: tool rows read in the secondary label colour, notices brighter.
    let title_color = if kind == "notification" { t.c.foreground.alpha_mul(0.8) } else { t.c.secondary_label };
    let ask = inspector::ask(app, item);
    // notificationChildThreadId: a subagent's or delegated task's notice opens its thread.
    let child_thread = Some(s(&item["source"], "childThreadId"))
        .filter(|c| kind == "notification" && !c.is_empty() && matches!(s(&item["source"], "kind"), "subagent" | "delegated_task"))
        .map(str::to_owned);
    let mut out = col().w_full().gap(4.0);
    let mut head = row()
        .gap(8.0)
        .py(4.0)
        .px(4.0)
        .center_y()
        .radius(6.0)
        .label(spoken)
        .key(head_key.clone())
        .child(if failed { icon(glyph, 16.0).color(glyph_color).help("Tool call failed") } else { icon(glyph, 16.0).color(glyph_color) })
        .child(text(title).font(theme::TEXT_SM).color(title_color).truncate().grow(1.0).min_w(0.0))
        .child(
            row().size(16.0, 16.0).center().opacity(if opens { 1.0 } else { 0.0 }).child(
                icon(&icons::CHEVRON_RIGHT, 12.0)
                    .color(t.c.icon_muted.alpha_mul(0.7))
                    .rotate(if expanded { std::f32::consts::FRAC_PI_2 } else { 0.0 }),
            ),
        );
    if opens {
        head = head.hover(t.c.muted.alpha_mul(0.4)).focusable(true).role("button").expanded(expanded).on_press_tx(move |app: &mut App, tx| {
            tx.keep_on_screen(head_key.clone());
            toggle(app, &id);
            if let Some(ask) = &ask
                && app.ui.chat.timeline.expanded.contains(&id)
            {
                inspector::fetch(app, ask);
            }
        });
    }
    out = out.child(match child_thread {
        Some(child) => row().w_full().gap(8.0).center_y().child(head.grow(1.0).min_w(0.0)).child(
            inline_button("Open subagent", false, t)
                .label("Open subagent thread")
                .on_press(move |app: &mut App| crate::shell::sidebar::open_thread(app, &child)),
        ),
        None => head.w_full(),
    });
    let inspected = (expanded && !todo && !matches!(kind, "reasoning" | "notification")).then(|| inspector::view(app, item, t)).flatten();
    if expanded && todo {
        let mut steps = col().w_full().gap(6.0).px(28.0);
        for step in array(item, "steps") {
            steps = steps.child(
                row()
                    .gap(8.0)
                    .child(
                        icon(
                            if s(step, "status") == "completed" {
                                &icons::CHECK
                            } else {
                                &icons::CIRCLE
                            },
                            14.0,
                        )
                        .color(t.c.muted_foreground),
                    )
                    .child(
                        text(s(step, "text"))
                            .font(theme::TEXT_SM)
                            .color(t.c.foreground),
                    ),
            );
        }
        out = out.child(steps);
    } else if let Some(body) = inspected {
        out = out.child(body);
    } else if expanded {
        let detail = if kind == "reasoning" {
            s(item, "text").to_owned()
        } else if kind == "notification" {
            s(item, "detail").to_owned()
        } else {
            ["input", "output", "fileName"]
                .iter()
                .filter_map(|k| {
                    if *k == "fileName" && !s(item, "fileName").is_empty() {
                        return Some(path_label.clone());
                    }
                    let v = &item[*k];
                    if v.is_null() {
                        None
                    } else {
                        Some(
                            v.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| v.to_string()),
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        out = out.child(
            col()
                .px(28.0)
                .child(markdown::view(app, &detail, s(item, "id"), t))
                .child(copy_button(app, &detail, t, "Copy")),
        );
    }
    if expanded {
        if kind == "file_change" {
            let route_thread = match app.frame_route() {
                crate::Route::Thread(id) => id.clone(),
                _ => String::new(),
            };
            let thread = Some(s(item, "sourceThreadId")).filter(|v| !v.is_empty()).map_or(route_thread, str::to_owned);
            let target = Some(s(item, "sourceItemId")).filter(|v| !v.is_empty()).unwrap_or(s(item, "id")).to_owned();
            out = out.child(
                row().px(28.0).child(
                    crate::kit::Button::new("Open diff")
                        .variant("outline")
                        .size("xs")
                        .on_press(move |app: &mut App| crate::panel::open_tool_diff(app, thread.clone(), target.clone()))
                        .build(t),
                ),
            );
        }
    }
    out
}

/// UserMessageProjectedStatus: a prompt that failed or was cancelled says so under it.
fn status_pill(status: &str, t: &T) -> El {
    text(status.to_owned())
        .font(theme::weight(theme::TEXT_3XS, theme::MEDIUM))
        .color(t.c.destructive)
        .px(6.0)
        .py(2.0)
        .radius(theme::radius::FULL)
        .border(1.0, t.c.destructive.alpha_mul(0.25))
        .fill(t.c.destructive.alpha_mul(0.08))
}

/// FoldedMessageHeader over an automation's or another agent's prompt: one line naming who sent
/// it and its first line; open, the whole prompt under it.
#[allow(clippy::too_many_arguments)]
fn folded_message(app: &App, item: &Value, who: lifecycle::Attribution, words: &str, open: bool, key: String, marks: Option<&find::Marks>, t: &T) -> El {
    let automation = who == lifecycle::Attribution::Automation;
    let sender = s(item, "senderThreadId");
    let label = if automation {
        "Automation".to_owned()
    } else {
        app.state()
            .threads
            .iter()
            .find(|r| !sender.is_empty() && s(r, "id") == sender)
            .map(|r| s(r, "title").trim().to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Agent".to_owned())
    };
    let plain = crate::chat::composer::chips::display(words).0;
    let summary = plain.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_owned();
    let header = row()
        .w_full()
        .gap(6.0)
        .px(12.0)
        .py(8.0)
        .center_y()
        .radius(16.0)
        .focusable(true)
        .role("button")
        .cursor(rune::Cursor::Pointer)
        .label(format!("{label}: {summary}"))
        .expanded(open)
        .on_press(move |app: &mut App| toggle(app, &key))
        .child(icon(if automation { &icons::CALENDAR_CLOCK } else { &icons::MESSAGES_SQUARE }, 16.0).color(t.c.muted_foreground))
        .child(text(label).font(theme::TEXT_SM).color(t.c.muted_foreground).truncate().max_w(160.0))
        .child(text(summary).font(theme::TEXT_SM).color(t.c.message_foreground).truncate().grow(1.0).min_w(0.0))
        .child(icon(if open { &icons::CHEVRON_UP } else { &icons::CHEVRON_DOWN }, 14.0).color(t.c.muted_foreground));
    let mut bubble = col().radius(16.0).fill(t.c.message_surface).child(header);
    if open {
        let mut body = col().key(format!("user-fold-body:{}", s(item, "id"))).w_full().gap(8.0).px(12.0).pb(12.0);
        for attachment in array(item, "attachments").iter().filter(|a| !s(a, "name").starts_with("preview-annotation-")) {
            body = body.child(attachments::view(app, attachment, t));
        }
        if !words.is_empty() {
            body = body.child(markdown::user(app, words, s(item, "id"), t, marks));
        }
        bubble = bubble.w_full().child(body.max_h(384.0).scroll(ScrollSpec { stick_bottom: false }));
    }
    bubble
}

pub(crate) fn respond(app: &mut App, thread: &str, request: &str, fields: Value) {
    send(app, request, requests::command(thread, request, fields));
}

pub(crate) fn responding(app: &App, request: &str) -> bool {
    app.ui.chat.timeline.responding.contains_key(request)
}

/// Dispatches a command answering `request`, once at a time.
fn send(app: &mut App, request: &str, command: Value) {
    let environment = app.ui.env.active.clone();
    send_on(app, &environment, request, command);
}

fn send_on(app: &mut App, environment: &str, request: &str, command: Value) {
    if responding(app, request) {
        return;
    }
    if let Some(net) = crate::env::net_of(app, environment) {
        let fallback = failure_fallback(&command);
        let rpc = net.dispatch(command);
        app.ui
            .chat
            .timeline
            .responding
            .insert(request.to_owned(), (environment.to_owned(), rpc, fallback));
        app.ui.chat.timeline.response_errors.remove(request);
    }
}

/// What a failed answer says when its error has no message (usePendingThreadRequests).
fn failure_fallback(command: &Value) -> &'static str {
    match (s(command, "type"), command.get("answers").is_some()) {
        ("thread.user-input.dismiss", _) => "Failed to dismiss the question.",
        ("runtime-request.respond", true) => "Failed to submit user input.",
        ("runtime-request.respond", false) => "Failed to submit approval decision.",
        _ => "An error occurred.",
    }
}

/// An RPC failure's typed error, out of its `[{_tag: "Fail", error}]` cause.
pub(crate) fn rpc_failure(cause: &Value) -> &Value {
    link::failure(cause)
}

pub fn poll(app: &mut App, tx: &mut rune::Tx) -> bool {
    let mut changed = attachments::poll(app, tx) | question::poll(app) | actions::poll(app) | plan::poll(app) | secret::poll(app) | feedback::poll(app) | mcp_sign_in::poll(app)
        | link::poll(app) | banners::poll(app) | child_approvals::poll(app) | subagent::poll(app) | worktree_setup::poll(app) | background_setup::poll(app)
        | inspector::poll(app) | md_links::poll(app) | history::poll(app, tx) | citation::poll(app, tx) | crate::chat::server_update::poll(app)
        | pending::poll(app, tx) | crate::chat::guest::poll(app) | math::poll(app) | announcer::poll(app) | listing::poll(app, tx);
    let mut pending = std::mem::take(&mut app.ui.chat.timeline.responding);
    pending.retain(|id, (env, rpc, fallback)| {
        let reply = app.src.net().and_then(|net| net.take_reply(*rpc))
            .or_else(|| crate::env::net_of(app, env).and_then(|net| net.take_reply(*rpc)));
        let Some(reply) = reply else {
            if crate::env::source(app, env).and_then(crate::data::Source::net_ref).is_none() {
                changed = true;
                app.ui.chat.timeline.response_errors.insert(id.clone(), "The environment disconnected.".into());
                return false;
            }
            return true;
        };
        changed = true;
        if let Err(error) = reply {
            app.ui.chat.timeline.response_errors.insert(id.clone(), crate::shell::palette::error_message(&error, fallback));
        }
        false
    });
    app.ui.chat.timeline.responding = pending;
    changed
}

/// An approval's icon and name by request kind (TimelinePendingApprovalRow APPROVAL_PRESENTATION).
/// Its glyph, its row's name and its detail's name (APPROVAL_PRESENTATION).
fn approval_presentation(kind: &str) -> (&'static rune::Icon, &'static str, &'static str) {
    match kind {
        "file-change" => (&icons::SQUARE_PEN, "File change approval", "File change"),
        "file-read" => (&icons::EYE, "File read approval", "File to read"),
        "permission" => (&icons::WRENCH, "App permission approval", "Permission request"),
        "mcp-elicitation" => (&icons::HAMMER, "App access approval", "App access request"),
        _ => (&icons::TERMINAL, "Command approval", "Command"),
    }
}

/// An inline text action (InlineButton): medium xs, foreground or muted.
fn inline_button(label: &str, strong: bool, t: &T) -> El {
    let color = if strong { t.c.foreground } else { t.c.muted_foreground };
    text(label)
        .font(theme::XS_MEDIUM)
        .color(color)
        .focusable(true)
        .role("button")
        .cursor(rune::Cursor::Pointer)
}

/// The messages and pending approvals shown beside a workflow run.
pub(crate) fn workflow_transcript(app: &App, environment: &str, thread: &str, projection: &Value, t: &T) -> El {
    let items = rows::ordered(projection);
    let mut body = col().gap(12.0).w_full().virtualize(80.0);
    for request in requests::pending_approvals(projection) {
        let item = items.iter().copied().find(|item| item["requestId"] == request["id"]);
        body = body.child(request_view_on(app, thread, request, item, false, Some(environment), t));
    }
    for item in items.into_iter().filter(|item| !rows::hidden(item)) {
        let label = match s(item, "type") {
            "user_message" => "User",
            "assistant_message" => "Agent",
            _ => continue,
        };
        let message = s(item, "text");
        if !message.is_empty() {
            let key = format!("workflow-transcript-{}", s(item, "id"));
            body = body.child(col().w_full().gap(4.0)
                .child(text(label).font(theme::XS_MEDIUM).color(t.c.muted_foreground))
                .child(markdown::view(app, message, &key, t)).key(key));
        }
    }
    body
}

/// An approval waiting in the timeline (TimelinePendingApprovalRow), or, with `child`, in a
/// child thread's card above the composer (ChildThreadApprovals).
fn request_view(app: &App, thread_id: &str, request: &Value, item: Option<&Value>, child: bool, t: &T) -> El {
    request_view_on(app, thread_id, request, item, child, None, t)
}

fn request_view_on(app: &App, thread_id: &str, request: &Value, item: Option<&Value>, child: bool, environment: Option<&str>, t: &T) -> El {
    let item = item.unwrap_or(request);
    let request_id = s(request, "id");
    let live = s(&request["responseCapability"], "type") == "live";
    let kind = [s(item, "requestKind"), s(request, "kind")].into_iter().find(|k| !k.is_empty()).unwrap_or("command");
    let (glyph, name, detail_name) = approval_presentation(kind);
    let detail = ["prompt", "detail", "command", "input"]
        .iter()
        .find_map(|k| item[*k].as_str().filter(|v| !v.trim().is_empty()).map(str::to_owned).or_else(|| (!item[*k].is_null() && !item[*k].is_string()).then(|| item[*k].to_string())))
        .unwrap_or_else(|| name.to_owned());
    let mut card = col().gap(4.0).w_full().px(4.0).py(4.0).label(name);
    card = card.child(
        row()
            .w_full()
            .gap(12.0)
            .child(icon(glyph, 16.0).color(t.c.icon_muted))
            .child(text(detail).font(theme::MONO_XS.lh(20.0)).color(t.c.foreground).selectable(true).label(detail_name).grow(1.0).shrink().min_w(0.0)),
    );
    let mut notes = col().pl(28.0).pb(4.0).gap(4.0);
    for key in ["appName", "reason"] {
        if let Some(v) = item[key].as_str().filter(|v| !v.is_empty()) {
            notes = notes.child(text(v).font(theme::TEXT_XS).color(t.c.muted_foreground).selectable(true));
        }
    }
    let responding = responding(app, request_id);
    let mut actions = row().flex_wrap().gap(8.0).center_y();
    if live {
        let more_key = format!("approval-more-{request_id}");
        let more = app.ui.chat.timeline.expanded.contains(&more_key);
        if !child {
            actions = actions
                .child(row().gap(4.0).center_y().child(icon(&icons::SHIELD, 12.0).color(t.c.warning)).child(text("Waiting for approval").font(theme::TEXT_XS).color(t.c.warning)))
                .child(text("·").font(theme::TEXT_XS).color(t.c.muted_foreground));
        }
        let options: Vec<(String, String, String)> = if array(item, "options").is_empty() {
            [("Cancel", "cancel"), ("Decline", "decline"), ("Always allow this session", "acceptForSession"), ("Approve", "accept")]
                .iter()
                .map(|(l, d)| (l.to_string(), d.to_string(), String::new()))
                .collect()
        } else {
            array(item, "options").iter().map(|o| (s(o, "label").to_owned(), s(o, "decision").to_owned(), s(o, "warning").trim().to_owned())).collect()
        };
        let primary = |d: &str| matches!(d, "accept" | "decline");
        let has_more = options.iter().any(|(_, d, _)| !primary(d));
        let ordered = options.iter().filter(|(_, d, _)| primary(d)).chain(options.iter().filter(|(_, d, _)| more && !primary(d)));
        for (label, decision, warning) in ordered {
            let (thread, r, decision) = (thread_id.to_owned(), request_id.to_owned(), decision.clone());
            let mut b = inline_button(label, decision == "accept", t);
            // ProviderApprovalOption.warning: a risky choice carries a warning sign and says why.
            if !warning.is_empty() {
                b = row().gap(4.0).center_y().focusable(true).role("button").label(label).cursor(rune::Cursor::Pointer).help(warning.clone())
                    .child(icon(&icons::TRIANGLE_ALERT, 12.0).color(t.c.warning))
                    .child(text(label.clone()).font(theme::XS_MEDIUM).color(if decision == "accept" { t.c.foreground } else { t.c.muted_foreground }));
            }
            let allowed = !responding && environment.is_none_or(|key| crate::settings::permissions::can_on(app, key, "orchestration:operate"));
            if allowed {
                let environment = environment.map(str::to_owned);
                b = b.on_press(move |app: &mut App| {
                    let fields = json!({"decision": decision});
                    if let Some(key) = &environment {
                        if crate::env::connected(app, key) && crate::settings::permissions::can_on(app, key, "orchestration:operate") {
                            send_on(app, key, &r, requests::command(&thread, &r, fields));
            }
                    } else {
                        respond(app, &thread, &r, fields);
                    }
                });
            }
            actions = actions.child(b.opacity(if allowed { 1.0 } else { 0.64 }));
        }
        if has_more {
            actions = actions.child(
                inline_button(if more { "Less" } else { "More" }, false, t)
                    .label("More approval options")
                    .on_press(move |app: &mut App| toggle(app, &more_key)),
            );
        }
    } else {
        let gone = if child {
            "Provider process is gone. Interrupt or restart the child thread to respond."
        } else {
            "Provider process is gone. Interrupt or restart the run to respond."
        };
        actions = actions.child(text(gone).font(theme::TEXT_XS).color(t.c.warning));
    }
    // A child card spells the explanation out under its actions instead.
    if !child && let Some(reason) = item["fullAccessOverride"].as_str() {
        actions = actions.child(inline_button("Why am I being asked this?", false, t).help(child_approvals::override_explanation(reason)));
    }
    notes = notes.child(actions);
    if let Some(error) = app.ui.chat.timeline.response_errors.get(request_id) {
        notes = notes.child(text(error).font(theme::TEXT_XS).color(t.c.destructive));
    }
    card.child(notes)
}

/// A loaded thread with nothing to show yet; the chat column shows the empty prompt instead.
pub fn is_empty(app: &App, thread_id: &str) -> bool {
    app.state().thread_views.get(thread_id).is_some_and(|v| v.synchronized) && listing::get(app, thread_id).is_some_and(|l| l.len() == 0)
}

/// The list's follow state and the clearance its floating composer needs (composer, banners):
/// the routed chat's, or a side chat pane's own, whose composer has no banner stack.
fn pane<'a>(app: &'a App, cx: &mut Cx<App>, thread_id: &str) -> (&'a Follow, f32, f32) {
    if in_side_pane(app, thread_id) {
        let composer_h = cx.layout_with(crate::chat::composer::SIDE_LANE, |r| r[3].round()).unwrap_or(112.0);
        return (&app.ui.chat.timeline.side_follow, composer_h, 0.0);
    }
    let composer_h = cx.layout_with("composer-lane", |r| r[3].round()).unwrap_or(112.0);
    (&app.ui.chat.timeline.follow, composer_h, banners::stack_h(cx))
}

fn in_side_pane(app: &App, thread_id: &str) -> bool {
    crate::chat::side::open_beside(app) == Some(thread_id)
}

thread_local! {
    /// Transcript rows built, memoized rows' rebuilds included; tests read it to prove
    /// scrolling and unrelated view runs build none.
    pub(super) static ROW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn counted(row: El) -> El {
    ROW_BUILDS.with(|n| n.set(n.get() + 1));
    row
}

/// The list's rows before and after the transcript.
#[derive(Clone, Copy, Debug, Hash, PartialEq)]
enum Extra {
    History,
    Parent,
    WorktreeSetup,
    Handoff,
    Now,
    Queue,
    Guests,
    ActionError,
    /// The zero-height row after the last one, which the anchored turn measures to.
    End,
    /// anchoredEndSpace: room after a new turn so its message rests near the top at the end.
    Space,
}

impl Extra {
    fn key(self) -> &'static str {
        match self {
            Extra::History => "timeline-row-history",
            Extra::Parent => "timeline-row-parent",
            Extra::WorktreeSetup => "timeline-row-worktree-setup",
            Extra::Handoff => "timeline-row-pending-handoff",
            Extra::Now => "timeline-row-now",
            Extra::Queue => "timeline-row-queue",
            Extra::Guests => "timeline-row-guests",
            Extra::ActionError => "timeline-row-action-error",
            Extra::End => pending::END,
            Extra::Space => "timeline-anchor-space",
        }
    }
}

/// A sent message shown ahead of its echo: its id, row key and steer marker.
struct Sent {
    id: String,
    key: String,
    steer: Option<&'static str>,
}

/// One view's list, shared by its key and build callbacks: the rows around the transcript, the
/// transcript, and what its rows read that only the view knows.
struct Frame {
    thread: String,
    t: T,
    width: f32,
    /// The lane's HTML preview span (`Lane::html`), which `item_view` reads.
    html: [f32; 2],
    /// What every memoized row reads of the app beyond its own items (`global_stamp`).
    global: u64,
    lead: Vec<Extra>,
    listing: Rc<listing::Listing>,
    sent: Vec<Sent>,
    trail: Vec<Extra>,
    /// The anchored turn's end space.
    space: f32,
    /// Find's first match index per transcript and sent row, while the bar has a query.
    marks: Option<Vec<Option<usize>>>,
    /// The prompt the workflow opening draws instead of its bubble.
    opening: Option<String>,
}

#[derive(Clone, Copy)]
enum Slot {
    Extra(Extra),
    Core(usize),
    Sent(usize),
}

impl Frame {
    fn len(&self) -> usize {
        self.lead.len() + self.listing.len() + self.sent.len() + self.trail.len()
    }

    fn slot(&self, mut i: usize) -> Option<Slot> {
        if i < self.lead.len() {
            return Some(Slot::Extra(self.lead[i]));
        }
        i -= self.lead.len();
        if i < self.listing.len() {
            return Some(Slot::Core(i));
        }
        i -= self.listing.len();
        if i < self.sent.len() {
            return Some(Slot::Sent(i));
        }
        i -= self.sent.len();
        self.trail.get(i).copied().map(Slot::Extra)
    }

    fn key(&self, i: usize) -> &str {
        match self.slot(i) {
            Some(Slot::Extra(x)) => x.key(),
            Some(Slot::Core(c)) => self.listing.key(c),
            Some(Slot::Sent(n)) => &self.sent[n].key,
            None => "",
        }
    }

    /// Changes whenever a row's key does, not with every revision: streamed text keeps it.
    fn keys_version(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.listing.keys_stamp, &self.lead, &self.trail).hash(&mut h);
        for sent in &self.sent {
            sent.key.hash(&mut h);
        }
        h.finish()
    }
}

/// What every memoized row reads of the app beyond its own items: the theme, the lane, the
/// clock's day, fold and wrap toggles, copy ticks, rewinds and forks in flight, thread titles,
/// loaded pictures, tool call visibility. These change rarely; when one does, the mounted rows
/// build once.
fn global_stamp(app: &App, thread: &str, t: &T, lane: &crate::chat::details::Lane, visibility: rows::Visibility) -> u64 {
    use std::fmt::Write;
    let ui = &app.ui.chat.timeline;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let _ = write!(listing::HashWrite(&mut h), "{:?}", t.c);
    (t.dark, t.code.to_bits(), t.px.to_bits(), t.math, lane.width.to_bits(), lane.html.map(f32::to_bits), visibility).hash(&mut h);
    let day = crate::data::Zone::Local.wall(app.now_ms).div_euclid(86_400_000);
    (actions::hour12(app), day).hash(&mut h);
    ui.copied.as_ref().filter(|(c, _)| copied(app, c)).map(|(c, _)| c).hash(&mut h);
    (listing::set_stamp(&ui.expanded), listing::set_stamp(&ui.wrapped), history::failed_stamp(app)).hash(&mut h);
    actions::memo_state(app, thread).hash(&mut h);
    (&ui.table_menu, &ui.diagram, app.state().shell_revision).hash(&mut h);
    h.finish()
}

/// What a transcript row needs from the rows around it.
struct Around<'a> {
    key: &'a str,
    steer: Option<&'static str>,
    /// A reply that shows its meta under it.
    meta: bool,
    /// The changed-files checkpoint under a reply.
    change: Option<&'a Value>,
    /// Its first find match index.
    mark: Option<usize>,
    /// Its place in the listing; sent messages have none.
    at: Option<usize>,
}

/// The workflow opening draws this prompt.
fn opens(f: &Frame, item: &Value) -> bool {
    let id = if s(item, "messageId").is_empty() { s(item, "id") } else { s(item, "messageId") };
    f.opening.as_deref() == Some(id)
}

/// A transcript row's memo version: what it reads beyond `Frame::global`. None builds it fresh
/// every time: rows with find marks, the opening, open folds, live rows and the kinds that read
/// much more of the app (requests, cards, tool rows).
fn row_version(app: &App, f: &Frame, row: &Row, around: &Around, stamp: &dyn Fn(&Value) -> u64) -> Option<u64> {
    if around.mark.is_some() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    around.key.hash(&mut h);
    match row {
        Row::User(item) if !opens(f, item) => {
            let text = s(item, "text");
            (stamp(item), around.steer, attachments::memo_stamp(app, item)?, markdown::signals(app, text)).hash(&mut h);
            f.listing.target(s(item, "id")).hash(&mut h);
            if !item["modelSwitch"].is_null() {
                lifecycle::model_switch_label(&item["modelSwitch"], crate::chat::composer::providers(app)).hash(&mut h);
            }
            if text.contains('$') {
                for skill in crate::chat::composer::chips::timeline_skills(app) {
                    listing::value_stamp(skill).hash(&mut h);
                }
            }
        }
        Row::Assistant(item) => {
            (stamp(item), around.meta, around.change.map(listing::value_stamp), markdown::signals(app, s(item, "text"))).hash(&mut h);
        }
        Row::Meta { item, .. } => stamp(item).hash(&mut h),
        Row::Work { id, label, items } if !app.ui.chat.timeline.expanded.contains(id) => (label, history::work_anchors(items)).hash(&mut h),
        _ => return None,
    }
    Some(h.finish())
}

/// List row `i`: a transcript row, memoized where its version says what it reads, or a row
/// around the transcript.
fn build_slot(app: &App, f: &Frame, i: usize) -> El {
    // Rows build after every view has run, and the routed chat's and a side chat's lanes differ.
    app.ui.chat.timeline.html_span.set(f.html);
    let p = app.state().thread_views.get(&f.thread).map_or(&listing::NULL, |v| &v.projection);
    let mark = |at: usize| f.marks.as_ref().and_then(|m| m.get(at).copied().flatten());
    match f.slot(i) {
        None => el(),
        Some(Slot::Extra(x)) => extra_view(app, f, x),
        Some(Slot::Core(c)) => {
            let core = &f.listing;
            let row = core.row(app, p, c);
            let change = core.change(app, p, c);
            let around = Around { key: core.key(c), steer: core.steer(c), meta: core.meta(c), change, mark: mark(c), at: Some(c) };
            transcript_row(app, f, p, row, &around, &|item: &Value| core.stamp(c, item))
        }
        Some(Slot::Sent(n)) => {
            let sent = &f.sent[n];
            let item = pending::sent(app, &sent.id).unwrap_or(&listing::NULL);
            let around = Around { key: &sent.key, steer: sent.steer, meta: false, change: None, mark: mark(f.listing.len() + n), at: None };
            transcript_row(app, f, p, Row::User(item), &around, &listing::value_stamp)
        }
    }
}

fn transcript_row(app: &App, f: &Frame, p: &Value, row: Row, around: &Around, stamp: &dyn Fn(&Value) -> u64) -> El {
    match row_version(app, f, &row, around, stamp) {
        Some(version) => rune::memo(format!("timeline-memo-{}", around.key), (f.global, version), || counted(build_row(app, f, p, row, around))),
        None => counted(build_row(app, f, p, row, around)),
    }
}

/// A row around the transcript.
fn extra_view(app: &App, f: &Frame, x: Extra) -> El {
    let (thread, t) = (f.thread.as_str(), &f.t);
    match x {
        Extra::History => col().w_full().children(history::view(app, thread, t)),
        Extra::Parent => col().w_full().children(parent_divider(app, thread, t)),
        Extra::WorktreeSetup => col().w_full().py(3.0).children(worktree_setup::view(app, thread, t)),
        Extra::Handoff => col().w_full().py(3.0).children(pending_handoff_view(app, thread, t)),
        Extra::Now => col().w_full().pt(3.0).children(now::view(app, thread, t)),
        Extra::Queue => col().w_full().py(3.0).children(queue::view(app, thread, t, f.width)),
        Extra::Guests => col().w_full().py(3.0).children(crate::chat::guest::pending(app, thread, t, f.width)),
        Extra::ActionError => col().w_full().py(3.0).children(actions::error(app, t)),
        Extra::End => el().w_full(),
        Extra::Space => el().w_full().h(f.space),
    }
}

/// A transcript row: a prompt, a reply, a fold, work, a request.
fn build_row(app: &App, f: &Frame, p: &Value, r: Row, around: &Around) -> El {
    let (t, thread_id) = (&f.t, f.thread.as_str());
    let marks = around.mark.and_then(|base| find::Marks::at(app, base, t.dark));
    let steer_marker = around.steer;
    let body = match r {
        Row::User(item) if opens(f, item) => subagent::opening(app, thread_id).map_or_else(el, |o| subagent::opening_view(app, &o, t)),
        Row::User(item) => {
            let skills = crate::chat::composer::chips::timeline_skills(app);
            let (who, words, task) = lifecycle::presentation(item);
            let folds = matches!(who, lifecycle::Attribution::Automation | lifecycle::Attribution::Agent);
            let open_key = format!("user-fold:{}", s(item, "id"));
            // A find match inside opens a folded prompt, as web's findReveal does.
            let open = !folds || marks.is_some() || app.ui.chat.timeline.expanded.contains(&open_key);
            let bubble = if folds {
                folded_message(app, item, who, words, open, open_key, marks.as_ref(), t)
            } else {
                let mut content = col().gap(8.0);
                // A guest's own words, not the text stored for the agent.
                let said = if matches!(who, lifecycle::Attribution::Guest) { words } else { s(item, "text") };
                // A picked element's crop shows in its chip's details, not as an image (TimelineUserMessageRow).
                for attachment in array(item, "attachments").iter().filter(|a| !s(a, "name").starts_with("preview-annotation-")) {
                    content = content.child(attachments::view(app, attachment, t));
                }
                if !said.is_empty() {
                    use crate::chat::composer::chips;
                    // Context links read as their chips (ContextChip inline in the bubble).
                    let (shown, links) = chips::display(said);
                    // `$skill` tokens read as skill chips (SkillInlineText).
                    let (shown, links, skilled) = chips::with_skills(shown, links, &skills);
                    // Text without chips renders as Markdown, as web's ChatMarkdown does.
                    let rich = links.is_empty() && skilled.is_empty();
                    let records = array(&item["context"], "records");
                    let mut chip_links = chip::links(&links, records);
                    chip_links.extend(chips::skill_links(&skilled, &skills));
                    let pills = links.into_iter().map(|c| {
                        let record = records.iter().find(|r| s(r, "contextId") == c.id);
                        (c.range, chips::style(&c.kind, record))
                    });
                    let pills = pills.chain(skilled.into_iter().map(|c| (c.range, chips::style("skill", None))));
                    let highlights = if rich { Vec::new() } else { marks.as_ref().map_or_else(Vec::new, |m| m.plain(&shown)) };
                    let found = if rich { marks.is_some() } else { !highlights.is_empty() };
                    // A find match inside shows the whole message, as web's findReveal does.
                    let fold_key = format!("user-full:{}", s(item, "id"));
                    let foldable = collapses(&shown);
                    let folded = foldable && !found && !app.ui.chat.timeline.expanded.contains(&fold_key);
                    let rendered = rich.then(|| markdown::user(app, said, s(item, "id"), t, marks.as_ref()));
                    // whitespace-pre-wrap wrap-break-word: `text` alone never wraps.
                    let mut body = text(shown)
                        .font(theme::TEXT_SM.lh(22.75))
                        .color(t.c.message_foreground)
                        .wrap_anywhere()
                        .selectable(true)
                        .pills(pills)
                        .text_highlights(highlights);
                    if !chip_links.is_empty() {
                        let (pressed, records) = (s(item, "id").to_owned(), records.to_vec());
                        for link in chip_links {
                            body = body.link(link);
                        }
                        body = body.on_link(move |app: &mut App, id: &str, tx: &mut rune::Tx| {
                            if chips::skill_link(id).is_some() {
                                app.ui.chat.timeline.chip = Some((pressed.clone(), id.to_owned()));
                            } else {
                                chip::pressed(app, &pressed, id, &records, tx);
                            }
                        });
                    }
                    let body = rendered.unwrap_or(body);
                    // max-h-44 with a 1.75rem fade, as CollapsibleUserMessageBody folds.
                    let body = if folded { col().w_full().max_h(176.0).clip_fade(0.0, 0.0, 0.0, 28.0).child(body) } else { body };
                    // guestBubbleClassName: a guest's message sits on the guest surface.
                    let surface = if matches!(who, lifecycle::Attribution::Guest) { theme::guest_surface(&t.c) } else { t.c.message_surface };
                    let mut bubble = col().key(chip::bubble_key(s(item, "id"))).padding(12.0).radius(16.0).fill(surface).child(body);
                    if foldable {
                        let label = if folded { "Show full message" } else { "Show less" };
                        // A full-width row here would let the text measure at its unwrapped width.
                        bubble = bubble.child(
                            crate::kit::button::Button::new(label)
                                .variant("ghost-muted")
                                .size("xs")
                                .on_press(move |app: &mut App| {
                                    if !app.ui.chat.timeline.expanded.remove(&fold_key) {
                                        app.ui.chat.timeline.expanded.insert(fold_key.clone());
                                    }
                                })
                                .build(t)
                                .expanded(!folded)
                                .self_end()
                                .mt(6.0),
                        );
                    }
                    content = content.child(bubble);
                }
                content
            };
            let bubble = bubble.max_w(f.width * 0.8);
            let status = s(item, "status");
            let pill = (!matches!(status, "" | "completed" | "pending" | "waiting")).then(|| status_pill(status, t));
            let switch = lifecycle::model_switch_label(&item["modelSwitch"], crate::chat::composer::providers(app));
            let sender = s(item, "senderThreadId").to_owned();
            let opener = match who {
                lifecycle::Attribution::Automation if task.is_some() => {
                    let task = task.unwrap_or_default().to_owned();
                    Some(inline_button("Open automation", false, t).on_press(move |app: &mut App| {
                        let key = app.ui.env.active.clone();
                        crate::settings::tasks::open_task(app, &key, &task);
                    }))
                }
                lifecycle::Attribution::Agent if !sender.is_empty() => {
                    Some(inline_button("Open thread", false, t).on_press(move |app: &mut App| crate::shell::sidebar::open_thread(app, &sender)))
                }
                _ => None,
            };
            col()
                    .w_full()
                    .hover_group()
                    .gap(4.0)
                    .pb(8.0)
                    .children(switch.map(|label| divider(t, None, label, t.c.muted_foreground, None, None)))
                    .children((who == lifecycle::Attribution::T3Code).then(|| {
                        row().w_full().justify_end().pr(4.0).child(text("Sent by T3 Code").font(theme::TEXT_2XS).color(t.c.muted_foreground.alpha_mul(0.7)))
                    }))
                    .children(lifecycle::guest_name(item).map(|name| row().w_full().justify_end().child(crate::chat::guest::name(name, t))))
                    .children(steer_marker.map(|help| row().w_full().justify_end().pr(4.0).child(work::steer_marker(help, t))))
                    .child(row().w_full().justify_end().child(bubble))
                    .children(pill.map(|pill| row().w_full().justify_end().pr(4.0).child(pill)))
                    .children(open.then(|| {
                        row().w_full().justify_end().pr(4.0).child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .children(opener)
                                .child(actions::user(app, thread_id, item, f.listing.target(s(item, "id")), t))
                                .group_opacity(0.0, 1.0),
                        )
                    }))
        }
        Row::Assistant(item) => col()
                .w_full()
                .hover_group()
                .px(4.0)
                .gap(6.0)
                // A finished reply with no words says so (TimelineAssistantRows).
                .child(markdown::reply(
                    app,
                    if s(item, "text").is_empty() && item["streaming"] != true { "(empty response)" } else { s(item, "text") },
                    s(item, "id"),
                    t,
                    marks.as_ref(),
                    item["streaming"] != true,
                ))
                .children(around.change.map(|c| changed::card(app, c, t)))
                .children(around.meta.then(|| row().child(actions::assistant(app, thread_id, item, t).group_opacity(0.0, 1.0)))),
        // AssistantMetaTimelineRow: always shown, under the work it follows.
        Row::Meta { item, .. } => col().w_full().px(4.0).pb(8.0).child(row().child(actions::assistant(app, thread_id, item, t))),
        Row::Working { start, compacting, .. } => {
            let label = rows::working_label(start, compacting, app.now_ms);
            let background = worktree_setup::background(app, thread_id);
            work::working_view(app, label, compacting, background.map(|snapshot| background_setup::chip(app, thread_id, snapshot, t)), t)
        }
        Row::Work { id, label, items } => {
            let expanded = app.ui.chat.timeline.expanded.contains(&id);
            let toggle_id = id.clone();
            let head_key = format!("fold-head-{id}");
            let anchors = history::work_anchors(&items);
            let load = history::work_load(app, &anchors, expanded);
            let label = if load == history::WorkLoad::Failed { format!("{label} · Couldn't load work. Click to retry.") } else { label };
            let mut body = col().w_full().gap(6.0).child(
                row()
                    .key(head_key.clone())
                    .w_full()
                    .py(4.0)
                    .px(4.0)
                    .gap(4.0)
                    .focusable(true)
                    .role("button")
                    .label(&label)
                    // Expanding at the bottom of a stuck list would push the header up.
                    .on_press_tx(move |app: &mut App, tx| {
                        tx.keep_on_screen(head_key.clone());
                        // An open fold whose work failed retries instead of closing.
                        let retry = history::clear_failed_work(app, &anchors) && app.ui.chat.timeline.expanded.contains(&toggle_id);
                        if !retry {
                            toggle(app, &toggle_id)
                        }
                    })
                    .child(
                        text(label)
                            .font(theme::TEXT_SM.lh(22.75))
                            .color(t.c.muted_foreground),
                    )
                    .child(
                        icon(
                            if expanded {
                                &icons::CHEVRON_DOWN
                            } else {
                                &icons::CHEVRON_RIGHT
                            },
                            14.0,
                        )
                        .color(t.c.muted_foreground),
                    ),
            );
            if load == history::WorkLoad::Loading {
                body = body.child(history::work_skeleton(t));
            }
            if expanded {
                let attempts = around.at.map(|c| f.listing.nested(p, c)).unwrap_or_default();
                for part in work::nest(&items, &attempts) {
                    let plain = match part {
                        work::Part::Attempt(fold, members) => {
                            body = body.child(work::attempt_view(app, &fold, &members, t));
                            continue;
                        }
                        work::Part::Plain(plain) => plain,
                    };
                    for entry in work::group(&plain) {
                        body = body.child(match entry {
                            work::Entry::One(item) if s(item, "type") == "assistant_message" => {
                                col().w_full().px(4.0).child(markdown::reply(app, s(item, "text"), s(item, "id"), t, marks.as_ref(), item["streaming"] != true))
                            }
                            work::Entry::One(item) => item_view(app, item, t),
                            work::Entry::Group(id, items) => work::group_view(app, &id, &items, t),
                        });
                    }
                }
            }
            col()
                .w_full()
                .pb(8.0)
                .child(body)
                .child(el().w_full().h(1.0).fill(t.c.border.alpha_mul(0.6)))
        }
        Row::Item(item) => item_view(app, item, t),
        Row::Tools { id, items } => work::group_view(app, &id, &items, t),
        Row::Thinking { .. } => {
            let preview = (f.listing.visibility == rows::Visibility::Zen).then(|| work::live_answer_preview(p)).flatten();
            work::thinking_view(app, preview, t)
        }
        Row::Attempt { id, items } => work::attempt_view(app, &id, &items, t),
        Row::Subagents { id, items } => subagent::group_view(app, &id, &items, t),
        Row::Request { request, item } => {
            if s(request, "kind") == "user_input"
                || item.is_some_and(|i| s(i, "type") == "user_input_request")
            {
                row()
                    .gap(12.0)
                    .px(4.0)
                    .py(4.0)
                    .child(icon(&icons::MESSAGE_CIRCLE, 16.0).color(t.c.muted_foreground))
                    .child(
                        text("Input requested")
                            .font(theme::TEXT_SM)
                            .color(t.c.muted_foreground),
                    )
            } else {
                request_view(app, thread_id, request, item, false, t)
            }
        }
    };
    col().key(around.key.to_owned()).w_full().py(3.0).child(body)
}


pub fn view(app: &App, cx: &mut Cx<App>, t: &T, thread_id: &str, lane: &crate::chat::details::Lane) -> El {
    let (Some(view), Some(plan)) = (app.state().thread_views.get(thread_id), listing::get(app, thread_id)) else {
        return el().grow(1.0);
    };
    let (follow, composer_h, banner_h) = pane(app, cx, thread_id);
    app.ui.chat.timeline.reduced_motion.set(cx.is_reduced_motion());
    app.ui.chat.timeline.html_span.set(lane.html);
    let routed = !in_side_pane(app, thread_id);
    // Sent messages show at once, until the server's copy takes their place.
    let mut steer = plan.ends_in_steer;
    let sent: Vec<Sent> = pending::shown(app, thread_id, &view.projection)
        .into_iter()
        .map(|m| {
            let marker = work::steer(m);
            let id = s(m, "id").to_owned();
            let sent = Sent { key: format!("timeline-row-{id}"), id, steer: marker.filter(|_| !steer) };
            steer = marker.is_some();
            sent
        })
        .collect();
    let anchor_row = pending::anchor(app, thread_id).filter(|_| routed).and_then(|id| {
        plan.user_row(id).map(|at| plan.key(at).to_owned()).or_else(|| sent.iter().find(|m| m.id == id).map(|m| m.key.clone()))
    });
    let shown = |extra: Extra, body: Option<El>| body.is_some().then_some(extra);
    let lead: Vec<Extra> = [shown(Extra::History, history::view(app, thread_id, t)), shown(Extra::Parent, parent_divider(app, thread_id, t))].into_iter().flatten().collect();
    let mut trail: Vec<Extra> = [
        shown(Extra::WorktreeSetup, worktree_setup::view(app, thread_id, t)),
        shown(Extra::Handoff, pending_handoff_view(app, thread_id, t)),
        shown(Extra::Now, now::view(app, thread_id, t)),
        shown(Extra::Queue, queue::view(app, thread_id, t, lane.width)),
        shown(Extra::Guests, crate::chat::guest::pending(app, thread_id, t, lane.width)),
        shown(Extra::ActionError, actions::error(app, t)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let list = format!("timeline-{thread_id}");
    // The composer floats over the list's bottom. Scroll extent counts the stack's own padding
    // but not the viewport's, so the clearance lives on the stack.
    let clearance = composer_h + crate::chat::composer::BOTTOM + 21.0 + banner_h;
    let mut space = 0.0;
    if let Some(anchor_row) = &anchor_row {
        trail.push(Extra::End);
        if let Some(h) = pending::end_space(cx, &list, anchor_row, clearance).filter(|h| *h >= 1.0) {
            trail.push(Extra::Space);
            space = h;
        }
    }
    let p = &view.projection;
    let transcript = plan.rows(app, p);
    let marks = find::starts(app, transcript.chain(sent.iter().map(|m| Row::User(pending::sent(app, &m.id).unwrap_or(&listing::NULL)))));
    let frame = Rc::new(Frame {
        thread: thread_id.to_owned(),
        t: *t,
        width: lane.width,
        html: lane.html,
        global: global_stamp(app, thread_id, t, lane, plan.visibility),
        lead,
        listing: plan.clone(),
        sent,
        trail,
        space,
        marks,
        opening: subagent::opening(app, thread_id).map(|o| o.message_id().to_owned()),
    });
    let mut stack = col().w(lane.width).growth(GrowthSpec::default()).pb(clearance);
    // The minimap keeps the prompts in view and the turn being read, and MCP apps and HTML pages
    // whose rows leave the list let their pages go, without a view run unless one must show.
    if routed {
        let (thread, lead) = (thread_id.to_owned(), frame.lead.len());
        let shift = |rows: &[(usize, String)]| rows.iter().map(|(at, id)| (at + lead, id.clone())).collect::<Vec<_>>();
        let (apps, pages) = (shift(&plan.apps), shift(&plan.pages));
        stack = stack.on_visible_rows(move |app: &mut App, r: std::ops::Range<usize>| {
            let apps_changed = crate::panel::mcp_app::in_view(app, &apps, r.clone()) | crate::panel::html_frame::in_view(app, &pages, r.clone());
            minimap::seen(app, &thread, r.start.saturating_sub(lead)..r.end.saturating_sub(lead)) | apps_changed
        });
    }
    let (keys, rows) = (frame.clone(), frame.clone());
    let stack = stack
        .virtual_rows(frame.len(), 100.0, move |_: &App, i| keys.key(i).to_owned().into(), move |app: &App, i| build_slot(app, &rows, i))
        .virtual_rows_version(frame.keys_version());
    let report = routed.then(|| pending::reporter(app, thread_id));
    col()
        .key(list)
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec { stick_bottom: true })
        .on_scroll_offset({
            let (opacity, offset) = (follow.opacity.clone(), follow.offset.clone());
            move |at: rune::ScrollPos| {
                let away = at.max[1] - at.offset[1] > AWAY;
                opacity.set(if away { 1.0 } else { 0.0 });
                offset.set(if away { [0.0, 0.0] } else { HIDDEN });
                if let Some(report) = &report {
                    report(at);
                }
            }
        })
        // Rows share the composer's lane, which the details card narrows.
        .pl(lane.left)
        .pt(21.0)
        .child(stack)
}

/// A pending question's panel, docked on top of the composer.
pub fn composer_requests(app: &App, t: &T) -> Option<El> {
    question::panel(app, t)
}

impl rows::Visibility {
    /// The setting as the open thread applies it: a find in progress reads Zen as Hide all, so
    /// the replies it matches stay reachable (MessagesTimeline `findActive`).
    pub fn of(app: &crate::App) -> Self {
        let chosen = Self::parse(crate::settings::value(app, "toolCallVisibility").as_str().unwrap_or(""));
        if chosen == Self::Zen && find::active(app) { Self::HideAll } else { chosen }
    }
}

#[cfg(test)]
mod tests {
    use super::collapses;

    #[test]
    fn only_the_open_side_chat_lists_in_the_side_pane() {
        let mut app = crate::App::new();
        app.route = crate::Route::Thread("parent".into());
        assert!(!super::in_side_pane(&app, "side"));
        crate::panel::open_side_chat(&mut app, "parent", "side");
        assert!(super::in_side_pane(&app, "side"));
        assert!(!super::in_side_pane(&app, "parent"), "the chat keeps its own follow state");
        app.route = crate::Route::Thread("other".into());
        assert!(!super::in_side_pane(&app, "side"));
    }

    #[test]
    fn a_failed_answer_names_what_failed() {
        use super::{failure_fallback, requests::command};
        use serde_json::json;
        assert_eq!(failure_fallback(&command("t", "r", json!({"decision": "accept"}))), "Failed to submit approval decision.");
        assert_eq!(failure_fallback(&command("t", "r", json!({"answers": {}}))), "Failed to submit user input.");
        assert_eq!(failure_fallback(&json!({"type": "thread.user-input.dismiss"})), "Failed to dismiss the question.");
    }

    /// The list mounts only the rows near the viewport and keeps each by its memo version:
    /// scrolling within the mounted window and view runs that change nothing a row reads build
    /// no rows, and scrolling far builds only the rows it brings in.
    #[test]
    fn scrolling_a_long_thread_builds_no_rows() {
        use super::ROW_BUILDS;
        use rune::{Cx, El, el};
        use serde_json::json;
        use std::cell::Cell;
        const THREAD: &str = "scroll-builds";
        const PAIRS: usize = 200;
        thread_local! {
            static VIEWS: Cell<usize> = const { Cell::new(0) };
        }
        fn view(s: &crate::App, cx: &mut Cx<crate::App>) -> El {
            VIEWS.with(|n| n.set(n.get() + 1));
            let lane = crate::chat::details::Lane { left: 0.0, width: 600.0, card: false, html: [0.0, 600.0] };
            el().size(600.0, 800.0).child(super::view(s, cx, &crate::theme::theme(true), THREAD, &lane))
        }
        let mut app = crate::App::new();
        let crate::data::Source::Fixture(state) = &mut app.src else { unreachable!("App::new runs on fixtures") };
        let messages: Vec<_> = (0..PAIRS)
            .flat_map(|i| {
                [
                    json!({"id": format!("u{i}"), "role": "user", "text": format!("Question {i}"), "createdAt": "2026-01-01T00:00:00Z"}),
                    json!({"id": format!("a{i}"), "role": "assistant", "text": format!("Answer {i}\n\nIn two paragraphs."), "createdAt": "2026-01-01T00:00:01Z"}),
                ]
            })
            .collect();
        let projection = json!({"thread": {"id": THREAD}, "messages": messages});
        state.thread_views.insert(THREAD.into(), s5_net::ThreadView { projection, synchronized: true, ..Default::default() });
        let mut rt = rune::Runtime::new(app, view, (600.0, 800.0), rune::Env::new(true, 1.0));
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let top = |rt: &rune::Runtime<crate::App>, key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect[1]);
        let last = format!("timeline-row-a{}", PAIRS - 1);
        let before = top(&rt, &last).expect("the list rests at its end, the last reply mounted");
        let mounted = rt.elements().into_iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("timeline-row-"))).count();
        assert!(mounted < PAIRS, "FAILED: only rows near the viewport mount, not all {} ({mounted})", PAIRS * 2);

        ROW_BUILDS.with(|n| n.set(0));
        VIEWS.with(|n| n.set(0));
        for _ in 0..4 {
            rt.wheel(300.0, 400.0, 40.0);
            rt.frame(1.0 / 60.0);
        }
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let after = top(&rt, &last).unwrap_or(f32::INFINITY);
        assert!(after > before + 20.0, "the wheel scrolled the list up: the last reply moved from {before} to {after}");
        assert_eq!(ROW_BUILDS.with(Cell::get), 0, "FAILED: scrolling within the mounted window builds no rows");
        // The minimap may ask once, when Next turn first has somewhere to go.
        assert!(VIEWS.with(Cell::get) <= 1, "FAILED: scrolling runs no view ({} ran)", VIEWS.with(Cell::get));

        ROW_BUILDS.with(|n| n.set(0));
        rt.update(|s, _| s.now_ms += 1);
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(ROW_BUILDS.with(Cell::get), 0, "FAILED: a view run that changes nothing the rows read keeps every mounted row");

        ROW_BUILDS.with(|n| n.set(0));
        for _ in 0..20 {
            rt.wheel(300.0, 400.0, 150.0);
            rt.frame(1.0 / 60.0);
        }
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        let built = ROW_BUILDS.with(Cell::get);
        assert!(built < PAIRS, "FAILED: scrolling far builds only the rows it brings in, not all {} ({built})", PAIRS * 2);
    }

    /// The whole window as `main` runs it, with its poll and its wheel hook, on a long thread: a
    /// trackpad fling over the transcript only moves the list's mounted window, so it runs no
    /// view (the sidebar, the composer and the details card stay as they were built).
    #[test]
    fn a_trackpad_fling_over_a_long_thread_runs_no_app_view() {
        use rune::{Cx, El, GesturePhase, WheelEvent};
        use std::cell::Cell;
        const COPIES: usize = 400;
        thread_local! {
            static VIEWS: Cell<usize> = const { Cell::new(0) };
            static POLLED: Cell<usize> = const { Cell::new(0) };
        }
        fn view(s: &crate::App, cx: &mut Cx<crate::App>) -> El {
            VIEWS.with(|n| n.set(n.get() + 1));
            crate::view(s, cx)
        }
        fn poll(s: &mut crate::App, t: f64, tx: &mut rune::Tx) -> bool {
            let changed = crate::poll(s, t, tx);
            if changed {
                POLLED.with(|n| n.set(n.get() + 1));
            }
            changed
        }
        let spec = rune::AppSpec { poll: Some(poll), on_key: Some(crate::on_key), ..rune::AppSpec::new("S5 Code", (1280.0, 800.0), crate::App::new, view) };
        let mut rt = rune::App::new(spec).on_wheel(crate::on_wheel).headless_runtime((1280.0, 800.0), rune::Env::new(true, 1.0));
        rt.check_live_only(false);
        let s = &mut rt.state;
        crate::scene_clock(s);
        let id = s.state().threads.iter().find(|t| t["title"] == "Replay showcase").map(|t| crate::data::s(t, "id").to_owned()).expect("the fixtures hold Replay showcase");
        let crate::data::Source::Fixture(state) = &mut s.src else { unreachable!("App::new runs on fixtures") };
        // The recorded turn, repeated: a few thousand rows of the server's own projection shape.
        let view_of = state.thread_views.get_mut(&id).expect("Replay showcase has a projection");
        let turn = view_of.projection["visibleTurnItems"].as_array().cloned().unwrap_or_default();
        let mut visible = Vec::with_capacity(turn.len() * COPIES);
        for copy in 0..COPIES {
            for (at, entry) in turn.iter().enumerate() {
                let mut entry = entry.clone();
                entry["position"] = (copy * turn.len() + at).into();
                entry["sourceItemId"] = format!("{}~{copy}", crate::data::s(&entry, "sourceItemId")).into();
                entry["item"]["id"] = format!("{}~{copy}", crate::data::s(&entry["item"], "id")).into();
                visible.push(entry);
            }
        }
        view_of.projection["visibleTurnItems"] = visible.into();
        s.navigate(crate::Route::Thread(id));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let rows = |rt: &rune::Runtime<crate::App>| -> Vec<(String, f32)> {
            rt.elements().into_iter().filter_map(|e| e.key.filter(|k| k.starts_with("timeline-row-")).map(|k| (k, e.rect[1]))).collect()
        };
        let mounted = rows(&rt);
        assert!(!mounted.is_empty() && mounted.len() < turn.len() * COPIES / 4, "FAILED: the thread opens with a window of its rows mounted ({})", mounted.len());
        let (last, before) = mounted.iter().max_by(|a, b| a.1.total_cmp(&b.1)).cloned().expect("a mounted row");

        VIEWS.with(|n| n.set(0));
        POLLED.with(|n| n.set(0));
        let at = |dy: f32, phase: GesturePhase, momentum: bool| WheelEvent::new(0.0, dy).at(760.0, 360.0).phase(phase).precise(true).momentum(momentum);
        let mut frames = 0;
        for _ in 0..3 {
            rt.wheel_event(at(0.0, GesturePhase::Began, false));
            rt.frame(1.0 / 60.0);
            for _ in 0..12 {
                rt.wheel_event(at(30.0, GesturePhase::Moved, false));
                rt.frame(1.0 / 60.0);
                frames += 1;
            }
            rt.wheel_event(at(0.0, GesturePhase::Ended, false));
            rt.frame(1.0 / 60.0);
            let mut dy = 40.0;
            while dy > 1.0 {
                rt.wheel_event(at(dy, GesturePhase::Moved, true));
                rt.frame(1.0 / 60.0);
                frames += 1;
                dy *= 0.9;
            }
            rt.wheel_event(at(0.0, GesturePhase::Ended, true));
            rt.frame(1.0 / 60.0);
        }
        let after = rows(&rt).into_iter().find(|(k, _)| *k == last).map_or(f32::INFINITY, |(_, y)| y);
        assert!(after > before + 300.0, "FAILED: the flings scrolled the transcript up: its last row moved from {before} to {after}");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let (views, polled) = (VIEWS.with(Cell::get), POLLED.with(Cell::get));
        // The minimap may ask when Previous or Next turn starts or stops having somewhere to go.
        assert!(views <= 3, "FAILED: a fling of {frames} wheel frames runs no app view ({views} ran; poll reported a change {polled} times)");
    }

    #[test]
    fn long_user_messages_fold() {
        assert!(!collapses("short"));
        assert!(!collapses(&"a\n".repeat(7)));
        assert!(collapses(&"line\n".repeat(8)));
        assert!(collapses(&"x".repeat(601)));
        assert!(!collapses(&" ".repeat(700)));
    }
}
