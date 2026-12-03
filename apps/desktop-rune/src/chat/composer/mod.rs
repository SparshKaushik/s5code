//! The composer (apps/web ChatComposer, ComposerSurface, ComposerPrimaryActions): a glass card
//! floating over the bottom of the chat lane with the editor, attach, the model chip and send.
//! Drafts are kept per thread (and one for the home draft), as the web composer draft store does.
//! `menu` is the @-mention and slash drawer, `picker` the model picker popover.

pub(crate) mod attachments;
pub mod dictation;
pub mod banners;
pub mod chips;
mod code_block;
mod file_preview;
pub(crate) mod context;
mod imports;
pub mod fanout;
mod lists;
mod menu;
mod picker;
mod prepare;
pub mod provider_icons;
mod search;
mod stash;
pub(crate) mod suggestion;
pub(crate) mod system_banners;
pub(crate) mod usage_limits;

use std::collections::{HashMap, HashSet};

use rune::{Color, Cursor, Cx, El, Key, KeyEvent, TextEdit, Tx, auto_grow, col, el, icon, row, spacer, text, text_input};
use serde_json::{Value, json};

use crate::chat::details::Lane;
use crate::chat::timeline::{plan, question};
use crate::data;
use crate::icons;
use crate::theme::{self, AlphaMul, T, radius};
use crate::{App, Route};

pub const PLACEHOLDER: &str = "Ask anything. @ files, $ skills, / commands";
/// Distance from the composer to the bottom of the chat area (`pb-5`).
pub const BOTTOM: f32 = 20.0;
/// The side chat pane's composer lane (`keyed` "composer-lane"), which its timeline clears.
pub const SIDE_LANE: &str = "side-composer-lane";

/// The new-thread draft centres its composer under the hero (ChatView's isDraftHeroState).
pub fn draft_hero(s: &App) -> bool {
    !matches!(s.frame_route(), Route::Thread(_))
}

/// Distance from the composer card to the bottom of the chat area: `BOTTOM`, or on the draft
/// hero what centres the card and its `BOTTOM` spacer in the area.
pub fn bottom_inset(s: &App, cx: &mut Cx<App>) -> f32 {
    if !draft_hero(s) {
        return BOTTOM;
    }
    let area = cx.layout_with("chat-body", |r| r[3]).unwrap_or(848.0);
    let card = cx.layout_with("composer", |r| r[3]).unwrap_or(112.0);
    hero_bottom(area, card)
}

fn hero_bottom(area: f32, card: f32) -> f32 {
    ((area - card + BOTTOM) / 2.0).max(BOTTOM).round()
}

pub struct Draft {
    pub edit: TextEdit,
    /// Paths of files queued to send with the message.
    pub attachments: Vec<String>,
    /// A model picked in this draft, overriding the thread's.
    pub model: Option<(String, String)>,
    pub runtime_mode: Option<String>,
    pub interaction_mode: Option<String>,
    /// An effort level picked in this draft (the model's effort option), overriding the thread's.
    pub effort: Option<String>,
    /// Records behind the prompt's context chips (`chips::pill_id`); a chip deleted from the
    /// prompt leaves its record unsent.
    pub contexts: Vec<Value>,
    /// Other model options picked in this draft (speed, agent, switches), as `{id, value}`.
    pub options: Vec<Value>,
    /// When the draft began (`DraftSessionState.createdAt`), ms; the sidebar lists newest first.
    pub created_at: i64,
    /// Each code block's info string (its language first), in block order (`code_block`).
    pub code_langs: Vec<String>,
}

impl Default for Draft {
    fn default() -> Draft {
        Draft {
            edit: TextEdit::new(""),
            attachments: Vec::new(),
            model: None,
            runtime_mode: None,
            interaction_mode: None,
            effort: None,
            contexts: Vec::new(),
            options: Vec::new(),
            created_at: data::now_ms(),
            code_langs: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct Ui {
    pub drafts: HashMap<String, Draft>,
    pub suggestion: suggestion::State,
    mention_drop_rect: Option<(String, [f32; 4])>,
    /// Highlighted row in the open @ or / menu.
    pub menu_active: usize,
    /// The trigger token Escape closed, so the menu stays shut until the token changes.
    pub menu_dismissed: Option<String>,
    pub picker: picker::Ui,
    pub stash: stash::Stash,
    pub dictation: dictation::Dictation,
    /// The permissions menu opened from the footer chip.
    pub permissions_open: bool,
    /// The overflow menu a narrow footer folds its mode controls into (CompactComposerControlsMenu).
    pub more_open: bool,
    /// The usage limits panel `/usage-limits` opened.
    pub usage: usage_limits::Panel,
    /// The code block language picker is open.
    pub code_menu: bool,
    /// The queued file open in ComposerFilePreviewDialog.
    file_preview: Option<file_preview::Open>,
    /// What the code block language picker's search holds.
    pub code_query: TextEdit,
    /// Threads whose send (composer.sendAndNewThread) opens their project's new-thread draft once
    /// it lands: the thread and its project.
    mention: menu::Mention,
    launches: Vec<(u64, String)>,
    /// Messages waiting on their attachments to be stored.
    uploads: Vec<attachments::Upload>,
    /// Question answers waiting on their files: thread, request, answers, and the question each
    /// stored record belongs to, in the order the records come back.
    answer_uploads: Vec<(String, String, Value, Vec<String>, attachments::Upload)>,
    /// Commands whose failure shows in the route's error banner (setThreadError).
    sends: Vec<(u64, Outgoing)>,
    pub context: context::Hover,
    /// The queued run being rewritten in the composer: thread and run.
    editing: Option<(String, String)>,
    /// The queued message's text when its edit began, to tell a changed edit apart.
    editing_original: String,
    editing_revision: u64,
    queued_saves: Vec<(u64, u64, String)>,
    queued_uploads: Vec<(u64, attachments::Upload)>,
    editing_attachments: Vec<Value>,
    /// Kept files whose chips were deleted from the edit; undo brings them back.
    editing_dropped: Vec<Value>,
    editing_records: Vec<Value>,
    /// The draft whose send was refused for its length; the message follows the prompt.
    length_error: Option<String>,
    /// Threads launched in the background, which stay closed when their launch lands.
    background: Vec<String>,
    /// The prompt Up last recalled: the draft it went into, the message, and the text.
    recalled: Option<(String, String, String)>,
    /// Drafts on disk: read once connected, then the last written copy and the next write check.
    stored: Option<String>,
    store_at: Option<std::time::Instant>,
    /// The quote chip comment being edited.
    citation: chips::CommentEditor,
    /// The side chat a composer is being drawn or run for (`within`, `acting`); none is the route's.
    target: std::cell::RefCell<Option<String>>,
    /// The side chat whose composer was used last, so the picker and menus open beside it.
    owner: Option<String>,
    fanout: fanout::State,
    typing: TypingGuard,
    /// Threads whose next send keeps its full history instead of compacting first.
    keep_full: HashSet<String>,
    thumbs: attachments::Thumbs,
    /// Pasted image and file chips whose attachments are downloading.
    imports: imports::Imports,
    /// Queued pictures being fitted under the image limits, by path.
    preparing: Vec<(String, prepare::Slot)>,
}

/// useComposerTypingGuard: a question or approval that arrives within `TYPING_IDLE_MS` of a
/// keystroke in the focused composer is held until typing goes idle, so the keystrokes never
/// land in its answer. One composer's keystrokes count at a time (`scope`, its draft key).
#[derive(Default)]
struct TypingGuard {
    scope: String,
    seen: HashSet<String>,
    held: HashSet<String>,
    last_typed: Option<i64>,
}

/// COMPOSER_TYPING_IDLE_MS.
const TYPING_IDLE_MS: i64 = 1500;

impl TypingGuard {
    /// A keystroke in draft `scope` at `now`; the requests already `pending` were seen before it.
    fn typed(&mut self, scope: &str, pending: Vec<String>, now: i64) {
        if self.scope != scope || self.last_typed.is_none() {
            *self = TypingGuard { scope: scope.to_owned(), seen: pending.into_iter().collect(), ..TypingGuard::default() };
        }
        self.last_typed = Some(now);
    }

    /// Holds requests new since the last look while the composer is focused and typed in.
    fn requests(&mut self, pending: &[String], focused: bool, now: i64) -> bool {
        let before = self.held.len();
        self.held.retain(|id| pending.contains(id));
        let mut changed = self.held.len() != before;
        let typing = focused && self.last_typed.is_some_and(|at| now - at < TYPING_IDLE_MS);
        for id in pending {
            if self.seen.insert(id.clone()) && typing {
                self.held.insert(id.clone());
                changed = true;
            }
        }
        changed
    }

    /// Typing went idle, the composer lost focus, or the message was sent.
    fn release(&mut self) -> bool {
        self.last_typed = None;
        let had = !self.held.is_empty();
        self.held.clear();
        had
    }

    fn idle(&self, now: i64) -> bool {
        self.last_typed.is_none_or(|at| now - at >= TYPING_IDLE_MS)
    }
}

/// A dispatched command's draft key, and the draft it sent (`stored_draft`) to put back when it
/// fails, or null when nothing was cleared.
struct Outgoing {
    key: String,
    draft: Value,
    /// The banner's message when the failure carries none.
    fallback: &'static str,
}

/// The draft key for a route: the thread id, or `home` for the new-thread draft.
/// A thread's draft is keyed by its id; a new-thread draft by its project (one per project, as
/// the web composer draft store keeps them), a bare home route naming the default project.
pub fn draft_key(s: &App, route: &Route) -> String {
    match route {
        Route::Thread(id) => id.clone(),
        Route::Home { project_id: Some(id) } => home_key(id),
        _ => crate::chat::home::default_project(s).map_or_else(|| "home".to_owned(), |p| home_key(data::s(p, "id"))),
    }
}

pub fn home_key(project: &str) -> String {
    format!("home:{project}")
}

/// The route the composer writes into: the side chat it is drawn or run for, else the frame's.
pub fn route(s: &App) -> Route {
    match s.ui.chat.composer.target.borrow().as_ref() {
        Some(side) => Route::Thread(side.clone()),
        None => s.frame_route().clone(),
    }
}

/// The side chat whose composer is being drawn or run.
pub(crate) fn drawing(s: &App) -> Option<String> {
    s.ui.chat.composer.target.borrow().clone()
}

/// A side chat's composer, which keys its elements apart.
fn side(s: &App) -> bool {
    s.ui.chat.composer.target.borrow().is_some()
}

/// Draws (or reads) as the composer of side chat `target`; `None` is the route's composer.
pub(crate) fn within<R>(s: &App, target: Option<String>, f: impl FnOnce() -> R) -> R {
    let previous = s.ui.chat.composer.target.replace(target);
    let out = f();
    s.ui.chat.composer.target.replace(previous);
    out
}

/// Runs `f` as the composer of `target`, which becomes the one its overlays open beside.
pub fn acting<R>(s: &mut App, target: Option<String>, f: impl FnOnce(&mut App) -> R) -> R {
    s.ui.chat.composer.owner = target.clone();
    let previous = s.ui.chat.composer.target.replace(target);
    let out = f(s);
    s.ui.chat.composer.target.replace(previous);
    out
}

/// A handler that runs for the composer being drawn, so a side chat's controls reach its draft.
pub(crate) fn act(s: &App, f: impl Fn(&mut App) + 'static) -> impl Fn(&mut App) + 'static {
    let at = drawing(s);
    move |s: &mut App| acting(s, at.clone(), |s| f(s))
}

pub(crate) fn act_tx(s: &App, f: impl Fn(&mut App, &mut Tx) + 'static) -> impl Fn(&mut App, &mut Tx) + 'static {
    let at = drawing(s);
    move |s: &mut App, tx: &mut Tx| acting(s, at.clone(), |s| f(s, tx))
}

pub(crate) fn act_key(s: &App, f: impl Fn(&mut App, &KeyEvent, &mut Tx) -> bool + 'static) -> impl Fn(&mut App, &KeyEvent, &mut Tx) -> bool + 'static {
    let at = drawing(s);
    move |s: &mut App, e: &KeyEvent, tx: &mut Tx| acting(s, at.clone(), |s| f(s, e, tx))
}

/// `base` for the composer being drawn: a side chat's composer keys its elements apart, so
/// layout reads and anchors find its own.
pub(crate) fn keyed(s: &App, base: &str) -> String {
    if side(s) { format!("side-{base}") } else { base.to_owned() }
}

/// The side chat open beside the route whose composer was used last.
fn side_owner(s: &App) -> Option<&str> {
    s.ui.chat.composer.owner.as_deref().filter(|o| crate::chat::side::open_beside(s) == Some(*o))
}

/// The pending question of the thread this composer writes into holds its editor.
fn asking(s: &App) -> bool {
    question::active(s).is_some()
}

fn question_editor(s: &App) -> Option<question::Editor> {
    question::editor(s)
}

fn plan_follow_up(s: &App) -> Option<(String, String)> {
    plan::follow_up(s)
}

/// Whether the composer being drawn is the one used last, which shows the shared drawers.
fn owns(s: &App) -> bool {
    side_owner(s).map(str::to_owned) == drawing(s)
}

/// The draft being typed: a queued message under edit keeps its own (`queued-edit:` target),
/// so the thread draft survives the edit.
fn active_key(s: &App) -> String {
    let route = route(s);
    match (&route, &s.ui.chat.composer.editing) {
        (Route::Thread(id), Some((thread, run))) if id == thread => format!("queued-edit:{thread}:{run}"),
        (route, _) => draft_key(s, route),
    }
}

/// A queued message under edit drops a stored file with its deleted chip, as a draft does.
fn reconcile_kept_files(s: &mut App) {
    if editing_run(s).is_none() {
        return;
    }
    let key = active_key(s);
    let composer = &mut s.ui.chat.composer;
    let Some(d) = composer.drafts.get(&key) else { return };
    chips::reconcile_kept_files(&d.edit, &d.contexts, &mut composer.editing_attachments, &mut composer.editing_dropped);
}

fn draft<'a>(s: &'a App) -> Option<&'a Draft> {
    s.ui.chat.composer.drafts.get(&active_key(s))
}

fn draft_mut(s: &mut App) -> &mut Draft {
    let key = active_key(s);
    s.ui.chat.composer.drafts.entry(key).or_default()
}

/// The queued run the open thread's composer is rewriting.
pub fn editing_run(s: &App) -> Option<&str> {
    let (thread, run) = s.ui.chat.composer.editing.as_ref()?;
    matches!(route(s), Route::Thread(id) if id == *thread).then_some(run.as_str())
}

pub fn edit_queued(s: &mut App, thread: &str, run: &str, text: &str) {
    let message = s.state().thread_views.get(thread).and_then(|view| {
        let run = view.projection["runs"].as_array()?.iter().find(|row| row["id"] == run)?;
        rows_messages(&view.projection).iter().find(|message| message["id"] == run["userMessageId"])
    });
    let kept = message.and_then(|m| m["attachments"].as_array()).cloned().unwrap_or_default();
    let records = message.and_then(|m| m["context"]["records"].as_array()).cloned().unwrap_or_default();
    let text = if text == crate::chat::timeline::actions::BOOTSTRAP_PROMPT { "" } else { text };
    let composer = &mut s.ui.chat.composer;
    if let Some((thread, run)) = composer.editing.take() {
        composer.drafts.remove(&format!("queued-edit:{thread}:{run}"));
    }
    composer.editing_revision += 1;
    composer.editing = Some((thread.to_owned(), run.to_owned()));
    composer.editing_attachments = kept;
    composer.editing_dropped.clear();
    composer.editing_records = records.clone();
    let d = draft_mut(s);
    d.edit = TextEdit::new("");
    append_chips_to(d, text, &records, " ");
    let original = d.edit.text.clone();
    s.ui.chat.composer.editing_original = original;
}

/// Leaves a queued-message edit (recoverQueuedMessageEdit): a changed edit moves into the thread's
/// draft when that is empty, so nothing typed is lost; otherwise the edit goes.
pub fn cancel_queued_edit(s: &mut App) {
    if editing_run(s).is_none() {
        return;
    }
    end_queued_edit(s);
    draft_mut(s).edit.focused = true;
}

/// What leaving a queued-message edit did with it (resolveQueuedEditExit).
#[derive(Debug, PartialEq)]
enum EditExit {
    Clean,
    Kept,
    Discarded,
}

fn edit_exit(changed: bool, thread_empty: bool) -> EditExit {
    match (changed, thread_empty) {
        (false, _) => EditExit::Clean,
        (true, true) => EditExit::Kept,
        (true, false) => EditExit::Discarded,
    }
}

fn end_queued_edit(s: &mut App) -> EditExit {
    let composer = &mut s.ui.chat.composer;
    let Some((thread, run)) = composer.editing.take() else { return EditExit::Clean };
    let edit = composer.drafts.remove(&format!("queued-edit:{thread}:{run}"));
    composer.editing_attachments.clear();
    composer.editing_dropped.clear();
    composer.editing_records.clear();
    let changed = edit.as_ref().is_some_and(|d| d.edit.text != composer.editing_original || !d.attachments.is_empty());
    let thread_empty = composer.drafts.get(&thread).is_none_or(|d| d.edit.text.trim().is_empty() && d.attachments.is_empty());
    let exit = edit_exit(changed, thread_empty);
    if let Some(edit) = edit.filter(|_| exit == EditExit::Kept) {
        let d = composer.drafts.entry(thread).or_default();
        d.edit = edit.edit;
        d.attachments = edit.attachments;
        d.contexts = edit.contexts;
    }
    exit
}

/// The edited run started or was cancelled elsewhere (onRunLeftQueue): the edit ends, and a
/// changed one says where it went, naming the thread since the user may be anywhere by now.
fn watch_queued_edit(s: &mut App) -> bool {
    let Some((thread, run)) = s.ui.chat.composer.editing.clone() else { return false };
    let Some(runs) = s.state().thread_views.get(&thread).and_then(|v| v.projection["runs"].as_array()) else { return false };
    if runs.iter().any(|r| r["id"] == run.as_str() && r["status"] == "queued") {
        return false;
    }
    let title = s.state().thread_row(&thread).map(|t| data::s(t, "title").to_owned());
    let place = title.filter(|t| !t.is_empty()).map_or_else(String::new, |t| format!(" in \u{201c}{t}\u{201d}"));
    const TITLE: &str = "Queued message is no longer queued";
    match end_queued_edit(s) {
        EditExit::Clean => {}
        EditExit::Kept => crate::shell::palette::toast_info(s, TITLE, Some(&format!("Your unsaved edit{place} was kept in the composer."))),
        EditExit::Discarded => {
            crate::shell::palette::toast_warning(s, TITLE, Some(&format!("Your unsaved edit{place} was discarded.")), Vec::new(), false);
        }
    }
    true
}

fn finish_queued_save(s: &mut App, revision: u64, thread: &str, result: Result<Value, Value>) {
    if s.ui.chat.composer.editing_revision != revision || s.ui.chat.composer.editing.is_none() {
        return;
    }
    let error = result.err().map(|error| crate::shell::palette::error_message(&error, "Could not save the edited queued message."));
    crate::chat::timeline::error_banner::set_local(s, thread, error.as_deref());
    if error.is_some() {
        return;
    }
    let focus = editing_run(s).is_some();
    let composer = &mut s.ui.chat.composer;
    if let Some((thread, run)) = composer.editing.take() {
        composer.drafts.remove(&format!("queued-edit:{thread}:{run}"));
        composer.editing_attachments.clear();
        composer.editing_dropped.clear();
        composer.editing_records.clear();
        if focus {
            draft_mut(s).edit.focused = true;
        }
    }
}

fn queued_edit_payload(thread: &str, run: &str, text: &str, kept: &[Value], mut records: Vec<Value>) -> Value {
    records.retain(|record| record["attachmentId"].as_str().is_none_or(|id| kept.iter().any(|a| a["id"] == id)));
    json!({
        "type": "queued-run.edit", "commandId": s5_net::uuid(), "threadId": thread,
        "runId": run, "text": text, "attachments": kept, "context": {"version": 1, "records": records},
    })
}

fn save_queued_edit(s: &mut App, thread: String, run: &str) {
    let Some(draft) = draft(s) else { return };
    let (text, new_records) = outgoing(draft);
    let text = text.trim();
    let composer = &s.ui.chat.composer;
    let kept = &composer.editing_attachments;
    let files = &draft.attachments;
    if text.is_empty() && kept.is_empty() && files.is_empty() {
        return;
    }
    if kept.len() + files.len() > attachments::MAX_ATTACHMENTS {
        let message = format!("A message can have at most {} attachments.", attachments::MAX_ATTACHMENTS);
        crate::chat::timeline::error_banner::set_local(s, &thread, Some(&message));
        return;
    }
    if let Some(error) = prompt_length_message(text) {
        crate::chat::timeline::error_banner::set_local(s, &thread, Some(&error));
        return;
    }
    let staged = match files.iter().map(|path| attachments::stage_upload(path)).collect::<Result<Vec<_>, _>>() {
        Ok(staged) => staged,
        Err(error) => {
            crate::chat::timeline::error_banner::set_local(s, &thread, Some(&error));
            return;
        }
    };
    let mut records = composer.editing_records.clone();
    for record in new_records {
        records.retain(|existing| existing["contextId"] != record["contextId"]);
        records.push(record);
    }
    let text = if text.is_empty() { crate::chat::timeline::actions::BOOTSTRAP_PROMPT } else { text };
    let payload = queued_edit_payload(&thread, run, text, kept, records);
    let Some(net) = s.src.net() else { return };
    let composer = &mut s.ui.chat.composer;
    let revision = composer.editing_revision;
    if staged.is_empty() {
        let request = net.dispatch(payload);
        composer.queued_saves.push((request, revision, thread));
    } else {
        let outgoing = Outgoing { key: thread.clone(), draft: Value::Null, fallback: SEND_FAILED };
        let upload = attachments::start(net, &thread, "", staged, payload, None, outgoing);
        composer.queued_uploads.push((revision, upload));
    }
}

/// How a message sent now is delivered (resolveComposerDispatchMode): an idle thread starts a
/// turn; a running one steers or queues per `followUpBehavior`, and the alternate key flips it.
/// A turn that cannot take steering, such as a compaction, always queues.
fn dispatch_mode(running: bool, can_steer: bool, follow_up: &str, alternate: bool) -> &'static str {
    if !running {
        return "auto";
    }
    if !can_steer {
        return "queue";
    }
    let queue_default = follow_up == "queue";
    if queue_default != alternate { "queue" } else { "steer" }
}

fn mode_for(s: &App, alternate: bool) -> &'static str {
    let can_steer = !ctx(s)
        .thread
        .and_then(|t| s.state().thread_views.get(data::s(t, "id")))
        .is_some_and(|v| crate::chat::timeline::queue::workflow(&v.projection).skips_compaction);
    let follow_up = crate::settings::value(s, "followUpBehavior");
    // A message sent while an approval waits redirects the agent (resolveComposerDispatchMode).
    let follow_up = if approvals(s).is_empty() { follow_up.as_str().unwrap_or("steer") } else { "steer" };
    dispatch_mode(running(s), can_steer, follow_up, alternate)
}

/// Approvals the open thread waits on; a message sent now declines them. One the typing guard
/// holds is not shown yet, so a send does not decline it.
fn approvals(s: &App) -> Vec<Value> {
    let Some(id) = ctx(s).thread.map(|t| data::s(t, "id")) else { return Vec::new() };
    let Some(view) = s.state().thread_views.get(id) else { return Vec::new() };
    let pending = crate::chat::timeline::requests::pending_approvals(&view.projection);
    pending.into_iter().filter(|r| !holds(s, data::s(r, "id"))).cloned().collect()
}

/// Whether the typing guard is holding request `id` back until typing goes idle.
pub(crate) fn holds(s: &App, id: &str) -> bool {
    s.ui.chat.composer.typing.held.contains(id)
}

/// The questions and approvals `thread` waits on (the typing guard's request ids).
fn pending_requests(s: &App, thread: &str) -> Vec<String> {
    let Some(view) = s.state().thread_views.get(thread) else { return Vec::new() };
    let requests = view.projection["runtimeRequests"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    requests
        .iter()
        .filter(|r| data::s(r, "status") == "pending" && !matches!(data::s(r, "kind"), "auth_refresh" | "dynamic_tool_call"))
        .map(|r| data::s(r, "id").to_owned())
        .filter(|id| !id.is_empty())
        .collect()
}

/// A keystroke in the composer being run.
fn typed(s: &mut App) {
    let key = active_key(s);
    let pending = pending_requests(s, &key);
    s.ui.chat.composer.typing.typed(&key, pending, data::now_ms());
}

/// Steps the typing guard (from `poll`): holds what arrives mid-typing, releases on idle or blur.
fn guard_typing(s: &mut App, now: i64) -> bool {
    let guard = &s.ui.chat.composer.typing;
    if guard.last_typed.is_none() {
        return false;
    }
    let scope = guard.scope.clone();
    let focused = s.ui.chat.composer.drafts.get(&scope).is_some_and(|d| d.edit.focused);
    if !focused || guard.idle(now) {
        return s.ui.chat.composer.typing.release();
    }
    let pending = pending_requests(s, &scope);
    s.ui.chat.composer.typing.requests(&pending, focused, now)
}

/// Prompts Up can recall (buildComposerPromptHistoryEntries): what the user typed themselves,
/// oldest first, with consecutive repeats folded into the newest.
fn history_entries(messages: &[Value]) -> Vec<(&str, String)> {
    let mut out: Vec<(&str, String)> = Vec::new();
    for m in messages {
        let own = data::s(m, "role") == "user"
            && m["context"]["guest"].is_null()
            && m["scheduledTaskId"].is_null()
            && data::s(m, "createdBy") != "agent";
        if !own {
            continue;
        }
        let text = data::s(m, "text").trim();
        let text = text.strip_prefix("Ultrathink:\n").unwrap_or(text).trim();
        if text.is_empty() || text.starts_with(plan::IMPLEMENTATION_PREFIX.trim_end()) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.1 == text => last.0 = data::s(m, "id"),
            _ => out.push((data::s(m, "id"), text.to_owned())),
        }
    }
    out
}

/// One Up (backward) or Down step (stepComposerPromptHistory): the recalled message and text,
/// `Some((None, ""))` to step past the newest back to an empty prompt, or None to leave the key.
fn step_history(entries: &[(&str, String)], recalled: Option<(&str, &str)>, current: &str, backward: bool) -> Option<(Option<String>, String)> {
    let active = recalled.filter(|(_, text)| *text == current).and_then(|(id, text)| {
        entries.iter().position(|(e, _)| *e == id).or_else(|| entries.iter().rposition(|(_, p)| p == text))
    });
    let pick = |i: usize| entries.get(i).map(|(id, p)| (Some(id.to_string()), p.clone()));
    match (backward, active) {
        (true, None) if !current.is_empty() => None,
        (true, None) => entries.len().checked_sub(1).and_then(pick),
        (true, Some(i)) => i.checked_sub(1).and_then(pick),
        (false, None) => None,
        (false, Some(i)) => pick(i + 1).or(Some((None, String::new()))),
    }
}

fn recall(s: &mut App, backward: bool, at_edge: bool) -> bool {
    if !at_edge { return false; }
    let Some(thread) = ctx(s).thread.map(|t| data::s(t, "id").to_owned()) else { return false };
    let has_chips = draft(s).is_some_and(|d| d.contexts.iter().any(|c| d.edit.pills().any(|(_, id)| id == chips::pill_id(c))));
    if editing_run(s).is_some() || has_attachments(s) || has_chips {
        return false;
    }
    let key = active_key(s);
    let current = draft(s).map(|d| d.edit.text.clone()).unwrap_or_default();
    let Some(view) = s.state().thread_views.get(&thread) else { return false };
    let entries = history_entries(rows_messages(&view.projection));
    let recalled = s.ui.chat.composer.recalled.as_ref().filter(|(k, ..)| *k == key).map(|(_, id, text)| (id.as_str(), text.as_str()));
    let Some((id, prompt)) = step_history(&entries, recalled, &current, backward) else { return false };
    s.ui.chat.composer.recalled = id.map(|id| (key, id, prompt.clone()));
    set_text(s, &prompt);
    true
}

fn rows_messages(p: &Value) -> &[Value] {
    p["messages"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// What the composer is writing into: a thread, or the home draft and its project.
pub struct Ctx<'a> {
    pub thread: Option<&'a Value>,
    pub project: Option<&'a Value>,
}

pub fn ctx(s: &App) -> Ctx<'_> {
    match route(s) {
        Route::Thread(id) => {
            let thread = s.state().thread_row(&id);
            let project = thread.and_then(|t| project_by_id(s, data::s(t, "projectId")));
            Ctx { thread, project }
        }
        _ => Ctx { thread: None, project: crate::chat::home::draft_project(s) },
    }
}

pub fn project_by_id<'a>(s: &'a App, id: &str) -> Option<&'a Value> {
    s.state().project_row(id)
}

pub fn providers(s: &App) -> &[Value] {
    s.state().config.as_ref().and_then(|c| c["providers"].as_array()).map_or(&[], |v| v.as_slice())
}

pub fn provider<'a>(s: &'a App, instance: &str) -> Option<&'a Value> {
    providers(s).iter().find(|p| data::s(p, "instanceId") == instance)
}

fn selection_of(v: &Value) -> Option<(String, String)> {
    let instance = data::s(v, "instanceId");
    (!instance.is_empty()).then(|| (instance.to_string(), data::s(v, "model").to_string()))
}

/// Option ids that name a model's reasoning control (REASONING_EFFORT_OPTION_IDS, `thinking`).
const REASONING_IDS: [&str; 7] = ["reasoningEffort", "effort", "reasoning", "variant", "reasoning_effort", "thinking_level", "thinking"];

/// The selected model's option descriptors.
pub fn descriptors(s: &App) -> Vec<Value> {
    let Some((instance, slug)) = selection(s) else { return Vec::new() };
    let Some(p) = provider(s, &instance) else { return Vec::new() };
    let model = p["models"].as_array().and_then(|models| models.iter().find(|m| data::s(m, "slug") == slug));
    let all = match model {
        Some(m) => m["capabilities"]["optionDescriptors"].as_array().cloned().unwrap_or_default(),
        // buildUnavailableModelOptionDescriptors: an OpenCode model gone from the catalog keeps
        // its saved options in view.
        None if data::s(p, "driver") == "opencode" => {
            let mut saved = source_options(s);
            for picked in draft(s).map(|d| d.options.clone()).unwrap_or_default() {
                saved.retain(|o| o["id"] != picked["id"]);
                saved.push(picked);
            }
            saved.iter().map(unavailable_descriptor).collect()
        }
        None => Vec::new(),
    };
    if crate::settings::value(s, "planModeEnabled") == true { all } else { without_plan_agent(all) }
}

/// A saved option of a model the provider no longer lists, as a descriptor.
fn unavailable_descriptor(saved: &Value) -> Value {
    let (id, value) = (data::s(saved, "id"), &saved["value"]);
    let label = saved_option_label(id);
    if value.is_boolean() {
        return json!({"id": id, "label": label, "type": "boolean", "currentValue": value});
    }
    let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    json!({"id": id, "label": label, "type": "select", "options": [{"id": value, "label": value}], "currentValue": value})
}

/// savedOptionLabel: a known option's name, else its id spaced at camel humps and capitalized.
fn saved_option_label(id: &str) -> String {
    let known = [("agent", "Agent"), ("effort", "Effort"), ("reasoningEffort", "Reasoning effort"), ("variant", "Reasoning")];
    if let Some((_, label)) = known.iter().find(|(k, _)| *k == id) {
        return (*label).to_owned();
    }
    let mut out = String::with_capacity(id.len() + 4);
    let mut prev: Option<char> = None;
    for c in id.chars() {
        if c.is_ascii_uppercase() && prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit()) {
            out.push(' ');
        }
        out.push(c);
        prev = Some(c);
    }
    let mut chars = out.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// `withoutPlanAgentOption`: with plan mode off, an `agent` select loses its Plan option.
fn without_plan_agent(descriptors: Vec<Value>) -> Vec<Value> {
    descriptors
        .into_iter()
        .filter_map(|mut d| {
            if d["type"] != "select" || d["id"] != "agent" {
                return Some(d);
            }
            let options: Vec<Value> = d["options"].as_array()?.iter().filter(|o| o["id"] != "plan").cloned().collect();
            if !options.iter().any(|o| o["id"] == d["currentValue"]) {
                let fallback = options.iter().find(|o| o["isDefault"] == true).or(options.first()).map(|o| o["id"].clone())?;
                d["currentValue"] = fallback;
            }
            d["options"] = Value::Array(options);
            Some(d)
        })
        .collect()
}

/// isReasoningControl.
fn is_reasoning(d: &Value) -> bool {
    (data::s(d, "type") == "select" && data::s(d, "role") == "reasoning") || REASONING_IDS.contains(&data::s(d, "id"))
}

/// The model's reasoning levels: the first reasoning select among its options.
pub fn effort_descriptor(s: &App) -> Option<Value> {
    descriptors(s).into_iter().find(|d| data::s(d, "type") != "boolean" && is_reasoning(d) && d["options"].is_array())
}

/// The effort column's control (columnControls' effort): the reasoning select, else a reasoning
/// switch such as Claude's `thinking`.
pub fn reasoning_control(s: &App) -> Option<Value> {
    let fast = speed_descriptor(s).map(|d| data::s(&d, "id").to_owned());
    effort_descriptor(s)
        .or_else(|| descriptors(s).into_iter().find(|d| data::s(d, "type") == "boolean" && is_reasoning(d) && Some(data::s(d, "id")) != fast.as_deref()))
}

pub const ULTRATHINK_IN_BODY_NOTE: &str = "Your prompt contains \"ultrathink\" in the text. Remove it to change this option.";

/// readPromptUltrathink is "body": the word stays once an `Ultrathink:` prefix is set aside.
fn ultrathink_in_body(prompt: &str) -> bool {
    let body = prompt.get(..11).filter(|p| p.eq_ignore_ascii_case("ultrathink:")).map_or(prompt, |_| prompt[11..].trim_start());
    mentions_ultrathink(prompt) && mentions_ultrathink(body)
}

/// The prompt's own "ultrathink" picks the level, so the levels lock (ultrathinkInBodyText):
/// only when the keyword drives the model's primary select.
pub fn effort_locked(s: &App) -> bool {
    let Some(d) = effort_descriptor(s) else { return false };
    let primary = descriptors(s).into_iter().find(|p| data::s(p, "type") == "select").is_some_and(|p| p["id"] == d["id"]);
    let injected = d["promptInjectedValues"].as_array().is_some_and(|v| !v.is_empty());
    primary && injected && draft(s).is_some_and(|d| ultrathink_in_body(&d.edit.text))
}

/// The selected model's effort descriptor id and its options, without the values a prompt
/// keyword turns on (ultrathink).
pub fn effort_options(s: &App) -> Option<(String, Vec<Value>)> {
    let d = effort_descriptor(s)?;
    let injected: Vec<&str> = d["promptInjectedValues"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let options = d["options"].as_array()?.iter().filter(|o| !injected.contains(&data::s(o, "id"))).cloned().collect();
    Some((data::s(&d, "id").to_owned(), options))
}

/// The footer's speed control (splitSpeed): Codex service tiers or a fast-mode switch.
pub fn speed_descriptor(s: &App) -> Option<Value> {
    let codex = selection(s).and_then(|(i, _)| provider(s, &i).map(|p| data::s(p, "driver") == "codex")).unwrap_or(false);
    descriptors(s).into_iter().find(|d| {
        (codex && data::s(d, "id") == "serviceTier" && data::s(d, "type") == "select") || (data::s(d, "id") == "fastMode" && data::s(d, "type") == "boolean")
    })
}

/// The options the effort column lists below the levels: everything but the levels and speed.
pub fn column_options(s: &App) -> Vec<Value> {
    let effort = reasoning_control(s).map(|d| data::s(&d, "id").to_owned());
    let speed = speed_descriptor(s).map(|d| data::s(&d, "id").to_owned());
    descriptors(s)
        .into_iter()
        .filter(|d| {
            let id = data::s(d, "id");
            Some(id) != effort.as_deref() && Some(id) != speed.as_deref() && matches!(data::s(d, "type"), "boolean" | "select")
        })
        .collect()
}

/// A descriptor's value for the next message: the draft's pick, the thread's, what the provider
/// reports, else the default choice (or off).
pub fn option_value(s: &App, d: &Value) -> Value {
    let id = data::s(d, "id");
    if let Some(v) = draft(s).and_then(|draft| draft.options.iter().find(|o| data::s(o, "id") == id)).map(|o| o["value"].clone()) {
        return v;
    }
    if let Some(v) = source_options(s).into_iter().find(|o| data::s(o, "id") == id).map(|o| o["value"].clone()) {
        return v;
    }
    if !d["currentValue"].is_null() {
        return d["currentValue"].clone();
    }
    if data::s(d, "type") == "boolean" {
        return Value::Bool(false);
    }
    d["options"].as_array().and_then(|o| o.iter().find(|o| o["isDefault"] == true)).map_or(Value::Null, |o| o["id"].clone())
}

pub fn set_option(s: &mut App, id: &str, value: Value) {
    let d = draft_mut(s);
    d.options.retain(|o| data::s(o, "id") != id);
    d.options.push(json!({"id": id, "value": value}));
    apply_thread_pick(s);
}

/// `useApplyThreadModelPick`: a pick on the thread's own provider instance is saved to the
/// thread now, so a restart or another device keeps it. Another instance replaces the live
/// session, which may hold an open question, so that pick still waits for a sent message.
fn apply_thread_pick(s: &mut App) {
    let Some((thread, pick)) = thread_pick(s) else { return };
    let Some(net) = s.src.net() else { return };
    let request = net.dispatch(json!({"type": "thread.metadata.update", "commandId": s5_net::uuid(), "threadId": thread, "modelSelection": pick}));
    watch(s, request, &thread, "Could not apply model selection.");
}

/// The thread and the selection to save on it, when the pick changed on its own instance.
fn thread_pick(s: &App) -> Option<(String, Value)> {
    let Route::Thread(thread) = route(s) else { return None };
    let current = &ctx(s).thread?["modelSelection"];
    let pick = model_selection(s)?;
    (pick["instanceId"] == current["instanceId"] && pick != *current && crate::chat::can_operate(s)).then_some((thread, pick))
}

fn set_effort(s: &mut App, effort: String) {
    draft_mut(s).effort = Some(effort);
    apply_thread_pick(s);
}

/// The level `step` places away from `current`, stopping at either end.
fn stepped(ids: &[String], current: Option<&str>, step: isize) -> Option<String> {
    let at = current.and_then(|c| ids.iter().position(|i| i == c))?;
    ids.get(at.checked_add_signed(step)?).cloned()
}

/// `composer.increaseEffort` / `composer.decreaseEffort` (stepReasoningEffort).
fn step_effort(s: &mut App, step: isize) {
    if effort_locked(s) {
        return;
    }
    let Some((_, options)) = effort_options(s) else { return };
    let ids: Vec<String> = options.iter().map(|o| data::s(o, "id").to_owned()).collect();
    if let Some(next) = stepped(&ids, effort(s).as_deref(), step) {
        set_effort(s, next);
    }
}

/// isClaudeUltrathinkPrompt: the word on its own, any case.
fn mentions_ultrathink(text: &str) -> bool {
    let lower = text.to_lowercase();
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    lower.match_indices("ultrathink").any(|(i, m)| !word(lower[..i].chars().next_back()) && !word(lower[i + m.len()..].chars().next()))
}

/// The options the selection already carries: the thread's (or, on a home draft, the source the
/// model came from) when the draft keeps that model, as `[{id, value}]`.
fn source_options(s: &App) -> Vec<Value> {
    let Some(thread) = ctx(s).thread else { return Vec::new() };
    let selection = &thread["modelSelection"];
    if draft(s).and_then(|d| d.model.clone()).is_some_and(|m| Some(m) != selection_of(selection)) {
        return Vec::new();
    }
    match &selection["options"] {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.iter().map(|(id, value)| json!({"id": id, "value": value})).collect(),
        _ => Vec::new(),
    }
}

/// The effort the next message runs at: the draft's pick, the thread's, else the default.
pub fn effort(s: &App) -> Option<String> {
    let (id, options) = effort_options(s)?;
    if let Some(e) = draft(s).and_then(|d| d.effort.clone()).filter(|e| options.iter().any(|o| data::s(o, "id") == e)) {
        return Some(e);
    }
    let listed = |v: &str| options.iter().any(|o| data::s(o, "id") == v);
    let thread = source_options(s).into_iter().find(|o| data::s(o, "id") == id).and_then(|o| o["value"].as_str().map(str::to_owned));
    let reported = effort_descriptor(s).and_then(|d| d["currentValue"].as_str().filter(|v| listed(*v)).map(str::to_owned));
    thread.or(reported).or_else(|| options.iter().find(|o| o["isDefault"] == true).map(|o| data::s(o, "id").to_owned()))
}

/// The modelSelection to send: the model plus its options, a picked effort replacing the thread's.
fn model_selection(s: &App) -> Option<Value> {
    let (instance, model) = selection(s)?;
    let mut options = source_options(s);
    let known: Vec<String> = descriptors(s).iter().map(|d| data::s(d, "id").to_owned()).collect();
    for picked in draft(s).map(|d| d.options.clone()).unwrap_or_default() {
        let id = data::s(&picked, "id").to_owned();
        if known.contains(&id) {
            options.retain(|o| data::s(o, "id") != id);
            options.push(picked);
        }
    }
    if let (Some(e), Some((id, _))) = (draft(s).and_then(|d| d.effort.clone()), effort_options(s)) {
        options.retain(|o| data::s(o, "id") != id);
        options.push(json!({"id": id, "value": e}));
    }
    let mut v = json!({"instanceId": instance, "model": model});
    if !options.is_empty() {
        v["options"] = Value::Array(options);
    }
    Some(v)
}

/// The model the next message goes to: the draft's pick, the thread's, else (on the home draft)
/// the project's most recent, its default, the settings default, then the first ready provider.
pub fn selection(s: &App) -> Option<(String, String)> {
    if let Some(m) = draft(s).and_then(|d| d.model.clone()) {
        return Some(m);
    }
    let c = ctx(s);
    if let Some(t) = c.thread {
        return selection_of(&t["modelSelection"]);
    }
    if let Some(m) = banners::draft_fallback_selection(s) {
        return Some(m);
    }
    if let Some(p) = c.project {
        let pid = data::s(p, "id");
        let recent = s.state().threads.iter().filter(|t| data::s(t, "projectId") == pid).max_by_key(|t| data::ts(t, "updatedAt"));
        if let Some(m) = recent.and_then(|t| selection_of(&t["modelSelection"])).or_else(|| selection_of(&p["defaultModelSelection"])) {
            return Some(m);
        }
    }
    if let Some(m) = s.state().config.as_ref().and_then(|c| selection_of(&c["settings"]["defaultModelSelection"])) {
        return Some(m);
    }
    providers(s).iter().find(|p| data::s(p, "status") == "ready").and_then(|p| {
        let model = *picker::listed(s, p).first()?;
        Some((data::s(p, "instanceId").to_string(), data::s(model, "slug").to_string()))
    })
}

pub fn model_name(s: &App, instance: &str, model: &str) -> String {
    provider(s, instance)
        .and_then(|p| p["models"].as_array()?.iter().find(|m| data::s(m, "slug") == model).map(|m| data::s(m, "name").to_string()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| model.to_string())
}

pub fn runtime_mode(s: &App) -> String {
    if let Some(m) = draft(s).and_then(|d| d.runtime_mode.clone()) {
        return m;
    }
    if let Some(t) = ctx(s).thread {
        return data::s(t, "runtimeMode").to_string();
    }
    default_runtime_mode(s)
}

/// `resolveComposerInteractionMode`: Chat whenever plan mode is off or the provider has no toggle.
pub fn interaction_mode(s: &App) -> String {
    if !supports_plan(s) {
        return "default".into();
    }
    if let Some(m) = draft(s).and_then(|d| d.interaction_mode.clone()) {
        return m;
    }
    ctx(s).thread.map(|t| data::s(t, "interactionMode").to_string()).filter(|m| !m.is_empty()).unwrap_or_else(|| "default".into())
}

/// A run is in flight on the open thread.
pub fn running(s: &App) -> bool {
    ctx(s).thread.is_some_and(|t| !t["activeRunId"].is_null())
}

/// `(mode, label, description, icon)` for each runtime mode (runtimeModeConfig.ts).
pub const RUNTIME_MODES: [(&str, &str, &str, &rune::Icon); 4] = [
    ("approval-required", "Supervised", "Ask before commands and file changes.", &icons::LOCK),
    ("auto-accept-edits", "Auto-accept edits", "Auto-approve edits, ask before other actions.", &icons::PEN_LINE),
    ("auto", "Auto", "Supported providers approve routine actions; others still ask.", &icons::SPARKLES),
    ("full-access", "Full access", "Allow commands and edits without prompts.", &icons::SHIELD_OFF),
];

/// A runtime mode the composer offers, and why an administrator's policy refuses it.
#[derive(Clone)]
pub struct ModeOption {
    pub mode: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub icon: &'static rune::Icon,
    pub disabled: Option<String>,
}

/// resolveCompatibleRuntimeMode + resolveRuntimeModeOptions: the provider's modes (all when it
/// names none), those above the policy's `maxRuntimeMode` disabled with the reason.
fn mode_options(supported: &[&str], policy: &Value) -> Vec<ModeOption> {
    let ceiling = RUNTIME_MODES.iter().position(|m| m.0 == data::s(&policy["limits"], "maxRuntimeMode"));
    RUNTIME_MODES
        .iter()
        .enumerate()
        .filter(|(_, m)| supported.is_empty() || supported.contains(&m.0))
        .map(|(rank, &(mode, label, description, icon))| ModeOption {
            mode,
            label,
            description,
            icon,
            disabled: ceiling.filter(|c| rank > *c).map(|c| format!("{} limits threads to {}.", data::s(policy, "organization"), RUNTIME_MODES[c].1)),
        })
        .collect()
}

pub fn runtime_mode_options(s: &App) -> Vec<ModeOption> {
    let supported: Vec<&str> = selection(s)
        .and_then(|(i, _)| provider(s, &i))
        .and_then(|p| p["supportedRuntimeModes"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let policy = s.state().config.as_ref().map_or(&Value::Null, |c| &c["managedPolicy"]);
    mode_options(&supported, policy)
}

/// The mode the thread really runs in: its own when the provider supports it, else the first
/// the provider does.
pub fn effective_runtime_mode(s: &App) -> String {
    let mode = runtime_mode(s);
    match runtime_mode_options(s).first() {
        Some(first) if !runtime_mode_options(s).iter().any(|o| o.mode == mode) => first.mode.to_owned(),
        _ => mode,
    }
}

/// Why a connection without `orchestration:operate` can't send, compact or stop.
const READ_ONLY: &str = "This connection cannot change threads.";

/// Why Send is refused (ChatView's and ChatComposer's sendDisabledReason), in web's order.
fn send_block(s: &App) -> Option<String> {
    let reason = if !crate::chat::can_operate(s) {
        Some(READ_ONLY)
    } else if crate::chat::details::run_on::preparing(s) {
        Some("Preparing machine")
    } else if rewinding(s) {
        Some("Rewinding conversation")
    } else if feedback_uploading(s) {
        Some("Sending feedback")
    } else if messages_loading(s) {
        Some("Messages loading")
    } else if matches!(route(s), Route::Thread(id) if crate::chat::timeline::worktree_setup::blocks_send(s, &id)) {
        Some("Preparing worktree")
    } else {
        crate::add_to_machine::send_block(s).or_else(|| attachment_block(s))
    };
    if let Some(reason) = reason {
        return Some(reason.to_owned());
    }
    let mode = effective_runtime_mode(s);
    runtime_mode_options(s).into_iter().find(|o| o.mode == mode).and_then(|o| o.disabled)
}

/// A Codex `/feedback` upload for the open thread is still on its way.
fn feedback_uploading(s: &App) -> bool {
    let Route::Thread(id) = route(s) else { return false };
    s.ui.chat.banners.feedback.get(&id).is_some_and(|entries| entries.iter().any(|(_, status)| *status == banners::FeedbackStatus::Uploading))
}

/// The open thread's messages have not loaded yet (resolveThreadSyncPhase's loading).
fn messages_loading(s: &App) -> bool {
    let Route::Thread(id) = route(s) else { return false };
    let state = s.state();
    !disconnected(s) && state.threads.iter().any(|t| data::s(t, "id") == id) && !state.thread_views.contains_key(&id)
}

/// No model can be picked: the catalog loaded with no provider to send to.
fn no_provider(s: &App) -> bool {
    s.state().config.is_some() && selection(s).is_none_or(|(i, _)| provider(s, &i).is_none())
}

/// A new-thread draft with no project to start in.
fn project_required(s: &App) -> bool {
    !matches!(route(s), Route::Thread(_)) && ctx(s).project.is_none()
}

fn disconnected(s: &App) -> bool {
    matches!(s.state().conn, s5_net::Conn::Closed(_))
}

/// The driver a started thread is bound to (deriveLockedProvider), unless its provider session
/// can hand the conversation to another.
pub fn locked_driver(s: &App) -> Option<String> {
    let t = ctx(s).thread?;
    let started = !data::s(t, "latestRunId").is_empty() || t["itemCount"].as_u64().is_some_and(|n| n > 0);
    if !started {
        return None;
    }
    if s.state().thread_views.get(data::s(t, "id")).is_some_and(|v| crate::chat::timeline::queue::supports_handoff(&v.projection)) {
        return None;
    }
    // A provider missing from the catalog still binds the thread to its own driver.
    let driver = |instance: &str| provider(s, instance).map(|p| data::s(p, "driver").to_owned()).or_else(|| (!instance.is_empty()).then(|| instance.to_owned()));
    let session = provider(s, data::s(t, "providerInstanceId")).map(|p| data::s(p, "driver").to_owned());
    session
        .or_else(|| driver(data::s(&t["modelSelection"], "instanceId")))
        .or_else(|| draft(s).and_then(|d| d.model.as_ref()).and_then(|(i, _)| driver(i.as_str())))
}

/// deriveResumableRunId: the latest run that ran, when it was interrupted or stopped at a usage
/// limit.
fn resumable_run(p: &Value) -> Option<String> {
    let runs = p["runs"].as_array()?;
    let end = |r: &Value| data::ts(r, "completedAt").unwrap_or(i64::MAX);
    let ran = |r: &&Value| data::s(r, "status") != "queued" && !(data::s(r, "status") == "cancelled" && r["startedAt"].is_null());
    let run = runs.iter().filter(ran).max_by_key(|r| (end(*r), r["ordinal"].as_i64().unwrap_or(0)))?;
    let limited = data::s(run, "status") == "failed"
        && crate::chat::timeline::error_banner::runtime_error(p).is_some_and(|e| e.class.as_deref() == Some("usage_limit"));
    (data::s(run, "status") == "interrupted" || limited).then(|| data::s(run, "id").to_owned())
}

fn held_queue(p: &Value) -> bool {
    p["runs"].as_array().into_iter().flatten().any(|r| data::s(r, "status") == "queued" && r["queueHeld"] == true)
}

/// The Resume action shows on an idle, resumable thread whose draft is empty (showResumeAction).
fn show_resume(s: &App) -> bool {
    let Some(t) = ctx(s).thread else { return false };
    let Some(view) = s.state().thread_views.get(data::s(t, "id")) else { return false };
    let empty = draft(s).is_none_or(|d| d.edit.text.trim().is_empty() && d.attachments.is_empty() && d.contexts.is_empty());
    empty && editing_run(s).is_none() && !running(s) && (resumable_run(&view.projection).is_some() || held_queue(&view.projection))
}

/// useComposerResume: continues the interrupted run, then releases the turns held behind it.
fn resume(s: &mut App) {
    let Some(id) = ctx(s).thread.map(|t| data::s(t, "id").to_owned()) else { return };
    let Some(view) = s.state().thread_views.get(&id) else { return };
    let (run, held) = (resumable_run(&view.projection), held_queue(&view.projection));
    if run.is_none() && !held {
        return;
    }
    let model = model_selection(s);
    crate::chat::timeline::error_banner::set_local(s, &id, None);
    let Some(net) = s.src.net() else { return };
    let mut requests = Vec::new();
    if let Some(run) = run {
        let mut cmd = json!({
            "type": "message.dispatch", "commandId": s5_net::uuid(), "createdBy": "user", "creationSource": "web",
            "threadId": id, "messageId": s5_net::uuid(), "manualContinuationOfRunId": run,
            "text": "Continue where you left off.", "attachments": [], "dispatchMode": {"type": "start_immediately"},
        });
        if let Some(m) = model {
            cmd["modelSelection"] = m;
        }
        requests.push(net.dispatch(cmd));
    }
    if held {
        requests.push(net.dispatch(json!({"type": "queue.resume", "commandId": s5_net::uuid(), "threadId": id})));
    }
    for request in requests {
        watch(s, request, &id, "Could not resume thread.");
    }
}

/// The send in flight for the open draft: its files uploading, or its thread launching.
pub(crate) fn send_busy(s: &App) -> bool {
    let key = active_key(s);
    let c = &s.ui.chat.composer;
    crate::workspaces::approval::busy(s)
        || (editing_run(s).is_some() && (c.queued_saves.iter().any(|(_, revision, _)| *revision == c.editing_revision)
        || c.queued_uploads.iter().any(|(revision, _)| *revision == c.editing_revision)))
        || c.uploads.iter().any(|u| u.outgoing.key == key) || c.sends.iter().any(|(r, o)| o.key == key && c.launches.iter().any(|(l, _)| l == r))
}

/// The mode new threads start in (`defaultRuntimeMode`); the footer names any other.
fn default_runtime_mode(s: &App) -> String {
    s.state().config.as_ref().map(|c| data::s(&c["settings"], "defaultRuntimeMode").to_string()).filter(|m| !m.is_empty()).unwrap_or_else(|| "full-access".into())
}

pub fn set_runtime_mode(s: &mut App, mode: &str) {
    draft_mut(s).runtime_mode = Some(mode.to_string());
    if let Route::Thread(id) = route(s)
        && let Some(net) = s.src.net()
    {
        net.dispatch(json!({"type": "thread.runtime-mode.set", "commandId": s5_net::uuid(), "threadId": id, "runtimeMode": mode}));
    }
}

fn toggle_plan(s: &mut App) {
    let next = if interaction_mode(s) == "plan" { "default" } else { "plan" };
    set_interaction_mode(s, next);
}

fn set_interaction_mode(s: &mut App, mode: &str) {
    draft_mut(s).interaction_mode = Some(mode.to_string());
    if let Route::Thread(id) = route(s)
        && let Some(net) = s.src.net()
    {
        net.dispatch(json!({"type": "thread.interaction-mode.set", "commandId": s5_net::uuid(), "threadId": id, "interactionMode": mode}));
    }
}

/// Submits the composer: sends the draft, or with a plan ready and nothing typed, implements it.
pub fn submit(s: &mut App) {
    send(s, false);
}

/// A browser annotation sent with Cmd/Ctrl+Enter: it is in the draft already, and sends when
/// the composer can (notifyDirectAnnotationAttached otherwise).
pub fn submit_annotation(s: &mut App) {
    if send_busy(s) || send_block(s).is_some() || asking(s) || no_provider(s) {
        let description = "Sending is unavailable right now. Finish the current action, then send.";
        return crate::shell::palette::toast_info(s, "Annotation attached to draft", Some(description));
    }
    send(s, false);
}

pub fn has_attachments(s: &App) -> bool {
    draft(s).is_some_and(|d| !d.attachments.is_empty())
}

/// The open thread is rewinding, so Send waits ("Rewinding conversation").
fn rewinding(s: &App) -> bool {
    matches!(route(s), Route::Thread(id) if crate::chat::timeline::actions::rewinding(s, &id))
}

/// getComposerPromptLengthValidationMessage: what the provider accepts in one turn.
const MAX_PROMPT_CHARS: usize = 120_000;

fn prompt_length_message(text: &str) -> Option<String> {
    let over = text.trim().encode_utf16().count().checked_sub(MAX_PROMPT_CHARS).filter(|n| *n > 0)?;
    let unit = if over == 1 { "character" } else { "characters" };
    Some(format!(
        "Prompt is {} {unit} over the {}-character limit. Shorten or split it before sending.",
        context::thousands(over as u64),
        context::thousands(MAX_PROMPT_CHARS as u64)
    ))
}

/// The length message under the editor, once a send was refused for it; it clears as the prompt
/// shrinks back under the limit.
fn length_error(s: &App) -> Option<String> {
    if s.ui.chat.composer.length_error.as_deref() != Some(active_key(s).as_str()) {
        return None;
    }
    let d = draft(s)?;
    prompt_length_message(&outgoing(d).0)
}

/// The thread contexts the open draft's prompt still links to (referencedThreadContexts).
pub(crate) fn attached_threads(s: &App) -> Vec<Value> {
    draft(s).map(|d| outgoing(d).1).unwrap_or_default().into_iter().filter(|r| data::s(r, "kind") == "thread").collect()
}

/// ComposerThreadContextChip's tooltips: a thread this machine can't read is invalid, and one
/// gone from this machine says so.
fn thread_notes(s: &App, contexts: &[Value]) -> Vec<(String, &'static str, bool)> {
    let Some(here) = crate::env::environment_id(s, &env_key(s)) else { return Vec::new() };
    let linked = linked_environment_ids(s);
    let threads = contexts.iter().filter(|r| data::s(r, "kind") == "thread");
    threads
        .filter_map(|r| {
            let id = chips::pill_id(r);
            if stranded(vec![r.clone()], &here, &linked).is_some() {
                return Some((id, chips::UNREADABLE_THREAD, true));
            }
            let gone = data::s(r, "environmentId") == here && !s.state().threads.iter().chain(&s.state().archived).any(|t| data::s(t, "id") == data::s(r, "threadId"));
            gone.then_some((id, chips::MISSING_THREAD, false))
        })
        .collect()
}

/// threadContextsOutsideEnvironment: the first attached thread on a machine `here` doesn't link to.
fn stranded(threads: Vec<Value>, here: &str, linked: &[String]) -> Option<Value> {
    threads.into_iter().find(|t| {
        let at = data::s(t, "environmentId");
        at != here && !linked.iter().any(|l| l == at)
    })
}

/// The draft as it is sent: chips as links with their records, code blocks fenced. Every queued
/// image and file carries a record, chip or not (buildMessageContext), bound to its upload at
/// delivery.
pub(crate) fn outgoing(d: &Draft) -> (String, Vec<Value>) {
    let (text, mut records) = match code_block::fenced(&d.edit, &d.code_langs) {
        Some(edit) => chips::outgoing(&edit, &d.contexts),
        None => chips::outgoing(&d.edit, &d.contexts),
    };
    // A queued edit's kept attachments ride in its own records (save_queued_edit).
    records.retain(|r| !matches!(data::s(r, "kind"), "image" | "file"));
    records.extend(chips::attached(&d.contexts, &d.attachments));
    (text, records)
}

/// parseStandaloneComposerSlashCommand: `/plan` or `/default` sent alone switches the mode.
fn standalone_mode(text: &str) -> Option<&'static str> {
    match text.trim().to_lowercase().as_str() {
        "/plan" => Some("plan"),
        "/default" => Some("default"),
        _ => None,
    }
}

fn send(s: &mut App, alternate: bool) {
    send_with(s, alternate, false);
}

/// Files gone from disk hold Send until they are attached again or removed.
fn attachment_block(s: &App) -> Option<&'static str> {
    if let Some(key) = question::files_key(s) {
        let files = s.ui.chat.composer.drafts.get(&key).map(|d| d.attachments.as_slice()).unwrap_or_default();
        if !files.is_empty() && s.state().config.is_none() {
            return Some("Update this server to send files with question answers");
        }
        return attachments::block_reason(files);
    }
    draft(s).and_then(|d| attachments::block_reason(&d.attachments))
}

/// Sends the draft. `background` is web's background submission intent: a new thread launches
/// without opening (composer.sendBackground), and a message to a thread opens a new draft in its
/// project after sending (composer.sendAndNewThread).
fn send_with(s: &mut App, alternate: bool, background: bool) {
    if dictation::intercept_send(s, alternate, background) { return; }
    send_after_layout_check(s, alternate, background, false);
}

fn send_after_layout_check(s: &mut App, alternate: bool, background: bool, layout_checked: bool) {
    // `/usage-limits` alone opens the panel instead of reaching the agent.
    if editing_run(s).is_none() && usage_limits::takes_prompt(s) {
        if usage_limits::open(s) {
            draft_mut(s).edit.clear();
        }
        return;
    }
    if editing_run(s).is_none() && banners::send_feedback(s) {
        return;
    }
    // A send now would leave a picture still being prepared behind.
    if draft(s).is_some_and(|d| s.ui.chat.composer.preparing.iter().any(|(p, _)| d.attachments.contains(p))) {
        crate::shell::palette::toast(s, "Still compressing a pasted image.", Some("Send again once its thumbnail appears."));
        return;
    }
    if imports::pending(s, &active_key(s)) {
        crate::shell::palette::toast(s, "Still bringing attached context into this message.", Some("Send again once its chip resolves."));
        return;
    }
    if let Some(thread) = crate::env::environment_id(s, &env_key(s)).and_then(|here| stranded(attached_threads(s), &here, &linked_environment_ids(s))) {
        let at = data::s(&thread, "environmentId");
        let owner = crate::env::keys(s).into_iter().find(|k| crate::env::environment_id(s, k).as_deref() == Some(at)).map(|k| crate::env::label(s, &k)).filter(|l| !l.is_empty());
        let owner = owner.unwrap_or_else(|| "its machine".into());
        let description = format!("This machine's agent can't read \"{}\". Remove it, or switch back to {owner} to send.", data::s(&thread, "title"));
        crate::shell::palette::toast_warning(s, "Attached thread is on another machine", Some(&description), Vec::new(), false);
        return;
    }
    if rewinding(s) || send_busy(s) || send_block(s).is_some() {
        return;
    }
    if disconnected(s) {
        let description = "Reconnecting to the environment. Try again once it is connected.";
        return crate::shell::palette::toast_warning(s, "Not connected: message not sent", Some(description), Vec::new(), false);
    }
    if project_required(s) {
        let description = "This draft no longer points to an available project.";
        return crate::shell::palette::toast_warning(s, "Choose a project first", Some(description), Vec::new(), false);
    }
    if no_provider(s)
        || attachment_block(s).is_some()
        || crate::add_to_machine::send_block(s).is_some()
    {
        return;
    }
    if let (Some(run), Route::Thread(thread)) = (editing_run(s).map(str::to_owned), route(s)) {
        save_queued_edit(s, thread, &run);
        return;
    }
    if crate::chat::details::run_on::holds_send(s) || fanout::send(s, alternate, background, layout_checked) {
        return;
    }
    let mode = mode_for(s, alternate);
    let key = active_key(s);
    let resume_compaction = context::resume_compaction(s).filter(|_| !keeps_full_history(s));
    let Some(d) = draft(s) else { return };
    let snapshot = stored_draft(d);
    let (text, contexts) = outgoing(d);
    let mut text = text.trim().to_string();
    if prompt_length_message(&text).is_some() {
        s.ui.chat.composer.length_error = Some(key);
        return;
    }
    // `/side` and `/btw` start a side chat, ahead of an open question or a plan follow-up.
    if crate::chat::side::parse(&text).is_some() {
        let attached = !d.attachments.is_empty() || !contexts.is_empty();
        crate::chat::side::send_command(s, &text, attached);
        return;
    }
    if let Some(mode) = standalone_mode(&text).filter(|_| supports_plan(s) && d.attachments.is_empty() && contexts.is_empty()) {
        set_interaction_mode(s, mode);
        draft_mut(s).edit.clear();
        return;
    }
    let kept: Vec<String> = d.attachments.iter().filter(|p| chips::keeps_attachment(p, &contexts)).cloned().collect();
    // A file that can no longer be sent keeps the draft as it is and says why.
    let uploads = match d.attachments.iter().filter(|p| chips::keeps_attachment(p, &contexts)).map(|p| attachments::stage(p)).collect::<Result<Vec<_>, _>>() {
        Ok(uploads) => uploads,
        Err(message) => {
            crate::chat::timeline::error_banner::set_local(s, &key, Some(&message));
            return;
        }
    };
    if let Route::Thread(thread) = route(s)
        && !text.is_empty()
    {
        let pending = approvals(s);
        if !pending.is_empty() {
            use crate::chat::timeline::requests;
            let pending: Vec<&Value> = pending.iter().collect();
            // An answer already on its way leaves the draft be (approvalRedirectNotice).
            if pending.iter().any(|r| crate::chat::timeline::responding(s, data::s(r, "id"))) {
                if !requests::takes_feedback(&pending) {
                    let notice = "An approval is already being answered, so your message wasn't sent.";
                    crate::shell::palette::toast_info(s, notice, Some("Send again when it's ready."));
                }
                return;
            }
            match requests::redirect(&thread, &pending, &text, !uploads.is_empty() || !contexts.is_empty()) {
                Err(message) => {
                    crate::chat::timeline::error_banner::set_local(s, &key, Some(message));
                    return;
                }
                Ok(commands) => {
                    let Some(net) = s.src.net() else { return };
                    for command in commands {
                        let request = net.dispatch(command);
                        s.ui.chat.composer.sends.push((request, Outgoing { key: key.clone(), draft: Value::Null, fallback: SEND_FAILED }));
                    }
                    // Feedback is the whole reply; otherwise the declines go first, then the steer.
                    if requests::takes_feedback(&pending) {
                        sent(s);
                        return;
                    }
                }
            }
        }
    }
    let (mut plan_ref, mut implementing) = (None, false);
    if text.is_empty()
        && uploads.is_empty()
        && contexts.is_empty()
        && let (Some((plan_id, markdown)), Route::Thread(id)) = (plan_follow_up(s), route(s))
    {
        // resolvePlanFollowUpSubmission: implementing leaves plan mode.
        text = format!("{}{}", plan::IMPLEMENTATION_PREFIX, markdown.trim());
        plan_ref = Some(json!({"threadId": id, "planId": plan_id}));
        implementing = true;
        set_interaction_mode(s, "default");
    }
    if text.is_empty() && uploads.is_empty() && contexts.is_empty() {
        return;
    }
    if !layout_checked && crate::chat::details::creates_worktree(s)
        && check_worktree_layout(s, alternate, background, snapshot.clone())
    {
        return;
    }
    let title = crate::chat::thread_title::seed(&text, &kept, &contexts);
    let model = model_selection(s);
    let (runtime, interaction) = (effective_runtime_mode(s), interaction_mode(s));
    let route = route(s);
    let project_id = ctx(s).project.map(|p| data::s(p, "id").to_string());
    let message_id = s5_net::uuid();
    // planComposerTurn: a cold Claude session compacts first, and the message queues behind it.
    let compact_first = resume_compaction.is_some() && !compact_command(&text);
    let compact = compact_first.then(|| compaction_command(model.clone()));
    let (thread_id, payload, launch) = match route {
        Route::Thread(id) => {
            let queue = mode == "queue" || compact_first;
            let mut cmd = json!({
                "type": "message.dispatch", "commandId": s5_net::uuid(), "createdBy": "user", "creationSource": "web",
                "threadId": id, "messageId": message_id, "text": text, "attachments": [], "titleSeed": title,
                "dispatchMode": {"type": if queue { "queue_after_active" } else { "start_immediately" }},
            });
            if !contexts.is_empty() {
                cmd["context"] = json!({"version": 1, "records": contexts});
            }
            if !queue {
                cmd["deliveryIntent"] = json!(mode);
            }
            if let Some(m) = model {
                cmd["modelSelection"] = m;
            }
            if let Some(plan_ref) = plan_ref {
                cmd["sourcePlanRef"] = plan_ref;
            }
            (id, cmd, false)
        }
        _ => {
            let Some(project_id) = project_id else { return };
            let thread_id = crate::panel::drawer::take_draft_thread(s, &project_id).unwrap_or_else(|| format!("thread:project:{project_id}:{}", s5_net::uuid()));
            let preset = crate::chat::home::take_workspace(s, &project_id);
            let draft_run = crate::chat::details::take_draft_workspace(s);
            // A sidebar "new thread on branch" preset wins over the details card's env mode.
            let workspace = if preset == json!({"type": "root"}) { draft_run.unwrap_or(preset) } else { preset };
            let mut params = json!({
                "commandId": s5_net::uuid(), "creationSource": "web", "threadId": thread_id, "projectId": project_id,
                "title": title, "generateTitle": true, "modelSelection": model, "runtimeMode": runtime,
                "interactionMode": interaction, "workspaceStrategy": workspace,
                "initialMessage": {"messageId": message_id, "text": text, "attachments": []},
            });
            if !contexts.is_empty() {
                params["initialMessage"]["context"] = json!({"version": 1, "records": contexts});
            }
            (thread_id, params, true)
        }
    };
    let launch = launch.then(|| thread_id.clone());
    // The new thread belongs to the machine the draft sent from (the balanced or chosen one,
    // which navigation made current), even if another is on screen when its reply lands.
    if let Some(id) = &launch {
        let machine = s.ui.env.active.clone();
        crate::env::adopt(s, id, &machine);
    }
    if background && launch.is_some() {
        s.ui.chat.composer.background.push(thread_id.clone());
    }
    let new_draft = background && launch.is_none();
    // optimisticUserMessages: a message to a thread shows before the server echoes it.
    let optimistic = (launch.is_none() && mode != "queue")
        .then(|| {
            // Its attachment records bind to the local ids its attachments show under.
            let pending = pending_attachments(s, &contexts);
            let mut records = contexts.clone();
            chips::bind(&mut records, &kept, pending.as_array().map(Vec::as_slice).unwrap_or_default());
            crate::chat::timeline::pending::message(&message_id, &text, &records, pending, mode == "steer")
        });
    s.ui.chat.composer.length_error = None;
    crate::chat::timeline::error_banner::set_local(s, &key, None);
    let outgoing = Outgoing { key, draft: snapshot, fallback: if implementing { "Failed to send plan follow-up." } else { SEND_FAILED } };
    let Some(net) = s.src.net() else { return };
    let composer = &mut s.ui.chat.composer;
    if let Some(mut compact) = compact {
        compact["threadId"] = json!(thread_id);
        let request = net.dispatch(compact);
        composer.sends.push((request, Outgoing { key: thread_id.clone(), draft: Value::Null, fallback: SEND_FAILED }));
    }
    if uploads.is_empty() {
        deliver(net, composer, payload, launch, json!([]), &[], outgoing);
    } else {
        composer.uploads.push(attachments::start(net, &thread_id, &message_id, uploads, payload, launch, outgoing));
    }
    crate::shell::star::prompt_sent(s);
    sent(s);
    if let Some(message) = optimistic {
        crate::chat::timeline::pending::show(s, &thread_id, message);
    }
    if new_draft {
        crate::shell::sidebar::new_local(s);
    }
}

/// The confirmation can outlive the active draft. Resume only the original send.
fn check_worktree_layout(s: &mut App, alternate: bool, background: bool, snapshot: Value) -> bool {
    let Some(project) = ctx(s).project else { return false };
    let checkout = crate::workspaces::Checkout::new(&s.ui.env.active, data::s(project, "id"));
    let title = data::s(project, "title").to_owned();
    let key = active_key(s);
    let route_at_send = route(s);
    let environment = checkout.environment.clone();
    let models = fanout::picks(s).cloned();
    let workspace = s.ui.chat.home.workspace.clone();
    let base = crate::chat::details::draft_base(s);
    crate::workspaces::approval::check(s, checkout, title, key.clone(), move |s| {
        if s.ui.env.active != environment || route(s) != route_at_send || s.route.is_modal() || active_key(s) != key {
            return;
        }
        if draft(s).map(stored_draft).as_ref() != Some(&snapshot)
            || fanout::picks(s) != models.as_ref() || s.ui.chat.home.workspace != workspace
            || crate::chat::details::draft_base(s) != base
        {
            crate::chat::timeline::error_banner::set_local(s, &key, Some("Draft changed while preparing this message. Review it and send again."));
            return;
        }
        send_after_layout_check(s, alternate, background, true);
    })
}

/// COMPACT_COMMAND_PATTERN: the message is itself a `/compact`.
fn compact_command(text: &str) -> bool {
    let lower = text.get(..8).map(str::to_ascii_lowercase);
    lower.as_deref() == Some("/compact") && text[8..].chars().next().is_none_or(char::is_whitespace)
}

/// The `/compact` T3 sends before a message to a cold session (`idleCompaction: "onReturn"`).
fn compaction_command(model: Option<Value>) -> Value {
    let mut cmd = json!({
        "type": "message.dispatch", "commandId": s5_net::uuid(), "createdBy": "user", "creationSource": "web",
        "messageId": s5_net::uuid(), "text": "/compact", "attachments": [], "idleCompaction": "onReturn",
        "dispatchMode": {"type": "start_immediately"},
    });
    if let Some(m) = model {
        cmd["modelSelection"] = m;
    }
    cmd
}

/// The open thread's next send keeps its full history (the Keep side of the toggle).
fn keeps_full_history(s: &App) -> bool {
    matches!(route(s), Route::Thread(id) if s.ui.chat.composer.keep_full.contains(&id))
}

fn toggle_full_history(s: &mut App) {
    let Route::Thread(id) = route(s) else { return };
    let keep = &mut s.ui.chat.composer.keep_full;
    if !keep.remove(&id) {
        keep.insert(id);
    }
}

/// Pasted files join the draft's attachments (ChatComposer onPaste): copied files as they are,
/// raw image data as a temporary PNG, and long text as a text file. Short text, text pasted with
/// Mod+Shift+V, and a queued-message edit paste as usual.
fn on_paste(s: &mut App, content: &rune::ClipboardContent, tx: &mut Tx) -> bool {
    let files: Vec<String> = content.files().iter().map(|p| p.display().to_string()).collect();
    if !files.is_empty() {
        add_files(s, files);
        return true;
    }
    if content.image().is_none() || !content.text().trim().is_empty() {
        // Inside a code block the text goes in verbatim, as web's editor pastes into fences.
        let in_code = draft(s).is_some_and(|d| code_block::in_block(&d.edit));
        if !in_code
            && let Some(fragment) = content.html().and_then(crate::chat::timeline::actions::decode_context_html)
            && paste_context(s, content.text(), &fragment)
        {
            return true;
        }
        // The key that pasted is still held: Shift is isPasteAsTextShortcut.
        let mods = tx.mods();
        return fold_paste(s, content.text(), mods.shift && !mods.alt);
    }
    let Some(image) = content.image().filter(|_| content.text().trim().is_empty()) else { return false };
    let path = std::env::temp_dir().join(format!("pasted-image-{}.png", s5_net::uuid()));
    if std::fs::write(&path, image.png()).is_err() {
        return false;
    }
    add_files(s, [path.display().to_string()]);
    true
}

/// useComposerAttachmentIntake's foldPastedText: a long paste becomes `pasted-text.txt`. True
/// when the paste was taken (folded, or refused with a toast).
fn fold_paste(s: &mut App, text: &str, as_text: bool) -> bool {
    let count = |t: &str| t.encode_utf16().count();
    // What stays of the prompt around the selection the paste replaces (wouldTextPasteExceedLimit).
    let (kept, names, queued) = match draft(s) {
        Some(d) => {
            let (start, end) = d.edit.range();
            let names: Vec<String> = d.attachments.iter().map(|p| attachments::file_name(p)).collect();
            (count(&d.edit.text[..start]) + count(&d.edit.text[end..]), names, d.attachments.len())
        }
        None => (0, Vec::new(), 0),
    };
    let exceeds = kept + count(text) > MAX_PROMPT_CHARS;
    if !attachments::folds_paste(text, as_text, exceeds) {
        return false;
    }
    let room = queued < attachments::MAX_ATTACHMENTS && !rewinding(s);
    let fits = text.len() as u64 <= attachments::MAX_FILE_BYTES;
    let path = (room && fits).then(|| attachments::write_pasted(&attachments::pasted_text_name(names.iter().map(String::as_str)), text)).flatten();
    match path {
        Some(path) => add_files(s, [path]),
        None if !exceeds => return false,
        None if !room => crate::shell::palette::toast_error_brief(s, "Pasted text is too large for this message", Some("Remove some text or an attachment, then paste again.")),
        None => crate::shell::palette::toast_error_brief(s, "Pasted text is too large to attach", Some("Reduce the clipboard contents or save a smaller excerpt as a file.")),
    }
    true
}

/// folderDropTarget: the composer's server shares this computer's files, so a dropped folder's
/// path means the same there. SSH forwards and WSL do not.
fn on_this_computer(s: &App) -> bool {
    let env = env_key(s);
    #[cfg(windows)]
    let wsl = crate::env::wsl_distro(s, &env).is_some();
    #[cfg(not(windows))]
    let wsl = false;
    crate::env::ssh::open_mode(s, &env) == crate::env::ssh::OpenMode::Local && !wsl
}

/// The environment the open route's composer sends to.
pub(crate) fn env_key(s: &App) -> String {
    let c = ctx(s);
    c.thread.or(c.project).map_or_else(|| s.ui.env.active.clone(), |row| crate::env::of(s, row))
}

/// A thread dropped from another machine that this one doesn't link to: its transcript joins
/// the draft as a file, since the agent can't read it there.
pub(crate) fn import_thread(s: &mut App, env: &str, environment_id: String, thread: &str) {
    acting(s, None, |s| imports::start_thread(s, env, environment_id, thread));
}

/// The environment ids the composer's agents can read threads on (linked machines).
pub(crate) fn linked_environment_ids(s: &App) -> Vec<String> {
    menu::linked_environment_ids(s)
}

/// Queues files in the open route's draft; the route's banner says why one was refused. A folder
/// becomes an @ mention instead, relative to the workspace it sits in.
pub(crate) fn add_files(s: &mut App, paths: impl IntoIterator<Item = String>) {
    let key = active_key(s);
    let root = menu::search_root(s);
    let (mut folders, files): (Vec<String>, Vec<String>) = paths.into_iter().partition(|p| std::path::Path::new(p).is_dir());
    if !folders.is_empty() && !on_this_computer(s) {
        crate::shell::palette::toast_error_brief(s, "Folders can only be referenced on a server running on this computer", None);
        folders.clear();
    }
    // While a question is open, folders become links in its answer and files go with it
    // (addComposerFolders, useComposerAttachmentIntake).
    let answer = question::files_key(s);
    if answer.is_some() {
        for folder in folders.drain(..) {
            if !insert_answer_text(s, &format!("{} ", chips::file_link(&folder)), "Unable to add folder") {
                break;
            }
        }
        if files.is_empty() {
            return;
        }
        if !question::takes_files(s) {
            return crate::shell::palette::toast_error_brief(s, "This question cannot accept attachments.", None);
        }
    }
    let chips_wanted = project_required(s);
    let d = s.ui.chat.composer.drafts.entry(answer.clone().unwrap_or_else(|| key.clone())).or_default();
    for folder in folders {
        let path = std::path::Path::new(&folder);
        let relative = root.as_deref().and_then(|r| path.strip_prefix(r).ok()).map(|p| p.display().to_string()).filter(|p| !p.is_empty());
        let name = path.file_name().map_or_else(|| folder.clone(), |n| n.to_string_lossy().into_owned());
        d.edit.insert_pill(relative.unwrap_or_else(|| folder.clone()), &name);
        d.edit.insert(" ");
        d.edit.focused = true;
    }
    let had = d.attachments.clone();
    let error = attachments::intake(&mut d.attachments, files.iter().cloned());
    let queued: Vec<String> = files.into_iter().filter(|f| d.attachments.contains(f)).collect();
    // An open question's answer takes no chips: its files ride beside it (ChatComposer's
    // insertAttachmentReferences).
    if answer.is_none() {
        let images_chip = chips_wanted || chips::has_text(&d.edit);
        let added: Vec<&String> = queued.iter().filter(|p| !had.contains(p)).collect();
        // A file whose chip was deleted comes back as a new one.
        d.contexts.retain(|r| !(data::s(r, "kind") == "file" && added.iter().any(|p| r[chips::LOCAL_PATH] == p.as_str()) && !chips::shows(&d.edit, r)));
        // Every new file goes in as a chip at the caret; images do only into a prompt with text,
        // an empty prompt showing just their tiles (imageAttachmentsGetChips). Files go first,
        // as web inserts them before its images finish compressing.
        let (images, files): (Vec<&String>, Vec<&String>) = added
            .into_iter()
            .filter(|p| chips::record_for(&d.contexts, p).is_none())
            .partition(|p| attachments::is_image(&attachments::file_name(p)));
        let images = if images_chip { images } else { Vec::new() };
        let records: Vec<Value> = files.into_iter().map(|p| chips::file(p)).chain(images.into_iter().map(|p| chips::image(p))).collect();
        chips::insert_attachments(&mut d.edit, &records);
        d.contexts.extend(records);
    }
    crate::chat::timeline::error_banner::set_local(s, &key, error.as_deref());
    let waker = s.ui.panel.waker.clone();
    for path in queued {
        let Some(mime) = attachments::image_type(&attachments::file_name(&path)) else { continue };
        let composer = &mut s.ui.chat.composer;
        if prepare::needed(&path, mime, attachments::MAX_IMAGE_BYTES) && !composer.preparing.iter().any(|(p, _)| *p == path) {
            let slot = prepare::start(path.clone(), attachments::file_name(&path), mime, attachments::MAX_IMAGE_BYTES as usize, waker.clone());
            composer.preparing.push((path, slot));
        }
    }
}

/// Pictures done preparing take their originals' places; a refused one leaves its drafts with
/// web's reason in the thread's error banner.
fn poll_prepared(s: &mut App) -> bool {
    let composer = &mut s.ui.chat.composer;
    let mut finished = Vec::new();
    composer.preparing.retain(|(path, slot)| match slot.lock().unwrap().take() {
        Some(result) => {
            finished.push((path.clone(), result));
            false
        }
        None => true,
    });
    let changed = !finished.is_empty();
    for (path, result) in finished {
        let composer = &mut s.ui.chat.composer;
        match result {
            Ok(None) => {}
            Ok(Some(prepared)) => {
                let prepared = prepared.display().to_string();
                for d in composer.drafts.values_mut() {
                    d.attachments.iter_mut().filter(|a| **a == path).for_each(|a| *a = prepared.clone());
                    d.contexts.iter_mut().filter(|r| r[chips::LOCAL_PATH] == path.as_str()).for_each(|r| r[chips::LOCAL_PATH] = json!(prepared));
                }
                composer.thumbs.rename(&path, &prepared);
            }
            Err(failure) => {
                let mut keys = Vec::new();
                for (key, d) in &mut composer.drafts {
                    if d.attachments.contains(&path) {
                        d.attachments.retain(|a| *a != path);
                        drop_attachment(d, &path);
                        keys.push(key.clone());
                    }
                }
                let reason = prepare::message(&attachments::file_name(&path), &failure);
                for key in keys {
                    crate::chat::timeline::error_banner::set_local(s, &key, Some(&reason));
                }
            }
        }
    }
    changed
}

/// Sends a message, or launches the thread it starts, with its stored attachments (stored from
/// `paths`) and its image and file records bound to them.
fn deliver(net: &mut s5_net::Net, composer: &mut Ui, mut payload: Value, launch: Option<String>, attachments: Value, paths: &[String], outgoing: Outgoing) {
    bind(&mut payload, paths, &attachments);
    let request = match launch {
        Some(thread_id) => {
            payload["initialMessage"]["attachments"] = attachments;
            let request = net.request("orchestration.launchThread", payload);
            composer.launches.push((request, thread_id));
            request
        }
        None => {
            payload["attachments"] = attachments;
            net.dispatch(payload)
        }
    };
    composer.sends.push((request, outgoing));
}

/// The payload's image and file records take the ids of the attachments stored from their files.
fn bind(payload: &mut Value, paths: &[String], stored: &Value) {
    let holder = if payload.get("initialMessage").is_some() { &mut payload["initialMessage"] } else { payload };
    let Some(records) = holder.get_mut("context").and_then(|c| c.get_mut("records")).and_then(Value::as_array_mut) else { return };
    chips::bind(records, paths, stored.as_array().map(Vec::as_slice).unwrap_or_default());
}

/// A sent home draft starts the next one fresh, so it picks up the new thread's model and the
/// default modes (useHandleNewThread); a thread draft keeps its overrides.
fn sent(s: &mut App) {
    s.ui.chat.composer.typing.release();
    if let Route::Thread(id) = route(s) {
        s.ui.chat.composer.keep_full.remove(&id);
    }
    let home = !matches!(route(s), Route::Thread(_));
    let d = draft_mut(s);
    if home {
        *d = Draft::default();
    } else {
        d.edit.clear();
        d.attachments.clear();
        d.contexts.clear();
    }
}

/// Puts a context chip at the caret of the open route's draft and gives it the caret
/// (addComposerContext): a terminal selection, a picked element, a PR.
pub fn add_context(s: &mut App, record: Value) {
    let d = draft_mut(s);
    d.edit.insert_pill(chips::pill_id(&record), &chips::sanitize_label(data::s(&record, "label"), data::s(&record, "kind")));
    d.edit.insert(" ");
    d.edit.focused = true;
    d.contexts.push(record);
}

/// Text added from elsewhere at the end of the open question's answer (insertComposerTextAtEnd),
/// after a space when it doesn't end in one; refused with `title`'s toast while the answer is
/// sending or takes no typing.
pub(crate) fn insert_answer_text(s: &mut App, text: &str, title: &str) -> bool {
    let Some(editor) = question::editor(s).filter(|_| question::takes_text(s)) else {
        crate::shell::palette::toast_error(s, title, Some("The composer is busy; try again once it is ready."));
        return false;
    };
    let edit = question::editor_edit(s, &editor.key);
    edit.set_caret(edit.text.len());
    if !edit.text.is_empty() && !edit.text.ends_with(char::is_whitespace) {
        edit.insert(" ");
    }
    edit.insert(text);
    edit.focused = true;
    true
}

/// Answers whose questions hold files: every file uploads, then the answers go with
/// `attachmentsByQuestionId` (onRespondToUserInput's getUploadedAttachments).
pub(crate) fn answer_with_files(s: &mut App, thread: &str, request: &str, answers: Value, files: Vec<(String, Vec<String>)>) {
    if answering_with_files(s, request) {
        return;
    }
    let mut staged = Vec::new();
    let (mut images, mut others) = (Vec::new(), Vec::new());
    for (qid, path) in files.iter().flat_map(|(qid, paths)| paths.iter().map(move |p| (qid, p))) {
        match attachments::stage_upload(path) {
            Ok(file) => {
                if matches!(file, attachments::Staged::Image(..)) { &mut images } else { &mut others }.push(qid.clone());
                staged.push(file);
            }
            Err(e) => return crate::chat::timeline::error_banner::set_local(s, thread, Some(&e)),
        }
    }
    // The stored records list images first, then files (attachments::advance).
    let split = images.into_iter().chain(others).collect();
    let Some(net) = s.src.net() else { return };
    let outgoing = Outgoing { key: thread.to_owned(), draft: Value::Null, fallback: ANSWER_FAILED };
    let upload = attachments::start(net, thread, "", staged, Value::Null, None, outgoing);
    s.ui.chat.composer.answer_uploads.push((thread.to_owned(), request.to_owned(), answers, split, upload));
}

const ANSWER_FAILED: &str = "Failed to submit user input.";

pub(crate) fn answering_with_files(s: &App, request: &str) -> bool {
    s.ui.chat.composer.answer_uploads.iter().any(|(_, r, ..)| r == request)
}

/// The stored records as `attachmentsByQuestionId`, `owners[i]` being record i's question.
fn by_question(owners: &[String], records: Vec<Value>) -> Value {
    let mut out = serde_json::Map::new();
    for (qid, record) in owners.iter().zip(records) {
        if let Value::Array(list) = out.entry(qid.clone()).or_insert_with(|| Value::Array(Vec::new())) {
            list.push(record);
        }
    }
    Value::Object(out)
}

/// Sends answers whose files are stored; a failed upload shows in the thread's banner.
fn poll_answer_uploads(s: &mut App) -> bool {
    let Some(net) = s.src.net() else { return false };
    let uploads = &mut s.ui.chat.composer.answer_uploads;
    let mut done = Vec::new();
    let mut i = 0;
    while i < uploads.len() {
        match attachments::advance(net, &mut uploads[i].4) {
            Ok(None) => i += 1,
            result => done.push((uploads.remove(i), result)),
        }
    }
    let changed = !done.is_empty();
    for ((thread, request, answers, split, _), result) in done {
        match result {
            Ok(records) => {
                let records = records.and_then(|r| r.as_array().cloned()).unwrap_or_default();
                let prefix = format!("question:{request}/");
                s.ui.chat.composer.drafts.retain(|key, _| !key.starts_with(&prefix));
                let fields = json!({"answers": answers, "attachmentsByQuestionId": by_question(&split, records)});
                crate::chat::timeline::respond(s, &thread, &request, fields);
            }
            Err(e) => {
                let message = crate::shell::palette::error_message(&e, ANSWER_FAILED);
                crate::chat::timeline::error_banner::set_local(s, &thread, Some(&message));
            }
        }
    }
    changed
}

/// Dropped threads join the draft, not a question's answer (which takes text only here).
pub(crate) fn takes_threads(s: &mut App) -> bool {
    if asking(s) {
        crate::shell::palette::toast_error_brief(s, "Unable to add thread", Some("The composer is busy; try again once it is ready."));
        return false;
    }
    true
}

/// "Add to chat" from a thread's terminal: the selection joins that thread's draft.
pub fn add_terminal_context(s: &mut App, thread: &str, terminal_id: &str, terminal_label: &str, line_start: usize, line_end: usize, text: &str) {
    add_thread_context(s, thread, chips::terminal(terminal_id, terminal_label, line_start, line_end, text));
}

/// Adds `record` to `thread`'s draft (a thread id or a new-thread draft's key), opening it first.
pub fn add_thread_context(s: &mut App, thread: &str, record: Value) {
    if draft_key(s, s.frame_route()) != thread {
        s.navigate(Route::Thread(thread.to_owned()));
    }
    add_context(s, record);
}

/// The contexts still in `thread`'s draft (their pill not deleted).
pub fn thread_contexts<'a>(s: &'a App, thread: &str) -> Vec<&'a Value> {
    let Some(d) = s.ui.chat.composer.drafts.get(thread) else { return Vec::new() };
    d.contexts.iter().filter(|c| d.edit.pills().any(|(_, id)| id == chips::pill_id(c))).collect()
}

/// Takes the context `context_id` and its pill out of `thread`'s draft.
pub fn remove_context(s: &mut App, thread: &str, context_id: &str) {
    let Some(d) = s.ui.chat.composer.drafts.get_mut(thread) else { return };
    let pills: Vec<String> = d.contexts.iter().filter(|c| data::s(c, "contextId") == context_id).map(chips::pill_id).collect();
    for pill in &pills {
        let range = d.edit.pills().find(|(_, id)| id == pill).map(|(r, _)| r);
        if let Some(range) = range {
            let end = range.end + usize::from(d.edit.text[range.end..].starts_with(' '));
            d.edit.set_selection(range.start, end);
            d.edit.insert("");
        }
    }
    d.contexts.retain(|c| data::s(c, "contextId") != context_id);
}

/// Opening a thread or the new-thread draft puts the caret in its composer (ChatView).
pub fn focus(s: &mut App, route: &Route) {
    let key = draft_key(s, route);
    s.ui.chat.composer.drafts.entry(key).or_default().edit.focused = true;
}

fn stop(s: &mut App) {
    let Some(t) = ctx(s).thread else { return };
    let (id, run) = (data::s(t, "id").to_string(), data::s(t, "activeRunId").to_string());
    let Some(net) = s.src.net() else { return };
    let request = if run.is_empty() {
        net.dispatch(json!({"type": "thread.stop", "commandId": s5_net::uuid(), "threadId": id}))
    } else {
        net.dispatch(json!({"type": "run.interrupt", "commandId": s5_net::uuid(), "threadId": id, "runId": run}))
    };
    s.ui.chat.composer.sends.push((request, Outgoing { key: id, draft: Value::Null, fallback: "Failed to interrupt the current turn." }));
}

/// Decodes the thumbnails views asked for; drops those of images no draft holds any more.
fn poll_thumbs(s: &mut App) -> bool {
    let waker = s.ui.panel.waker.clone();
    let composer = &mut s.ui.chat.composer;
    let drafts = &composer.drafts;
    composer.thumbs.poll(waker, |path| drafts.values().any(|d| d.attachments.iter().any(|a| a == path)))
}

/// Folds server replies the composer waits on (launches, file searches). Called from `poll`.
pub fn poll(s: &mut App) -> bool {
    let local = dictation::poll(s) | guard_typing(s, data::now_ms()) | poll_thumbs(s) | poll_prepared(s);
    if s.src.net().is_none() {
        return local;
    }
    let mut changed = local | suggestion::poll(s) | persist(s) | stash::persist(s) | usage_limits::poll(s) | imports::poll(s) | watch_queued_edit(s) | poll_answer_uploads(s);
    let Some(net) = s.src.net() else { return false };
    let composer = &mut s.ui.chat.composer;
    let mut queued_results = Vec::new();
    composer.queued_saves.retain(|(request, revision, thread)| {
        let Some(result) = net.take_reply(*request) else { return true };
        queued_results.push((*revision, thread.clone(), result));
        false
    });
    let mut i = 0;
    while i < composer.queued_uploads.len() {
        let (revision, upload) = &mut composer.queued_uploads[i];
        if *revision != composer.editing_revision || composer.editing.is_none() {
            composer.queued_uploads.remove(i);
            continue;
        }
        let Some(result) = attachments::advance(net, upload).transpose() else {
            i += 1;
            continue;
        };
        let (revision, mut upload) = composer.queued_uploads.remove(i);
        let thread = upload.outgoing.key;
        match result {
            Ok(added) => {
                bind(&mut upload.payload, &upload.paths, &added);
                if let Some(kept) = upload.payload["attachments"].as_array_mut() {
                    kept.extend(added.as_array().into_iter().flatten().cloned());
                }
                let request = net.dispatch(upload.payload);
                composer.queued_saves.push((request, revision, thread));
            }
            Err(error) => queued_results.push((revision, thread, Err(error))),
        }
        changed = true;
    }
    let mut failed = Vec::new();
    let mut i = 0;
    while i < composer.uploads.len() {
        let Some(stored) = attachments::advance(net, &mut composer.uploads[i]).transpose() else {
            i += 1;
            continue;
        };
        let upload = composer.uploads.remove(i);
        let messages = std::iter::once((upload.payload, upload.launch, upload.outgoing)).chain(upload.also);
        for (payload, launch, outgoing) in messages {
            match &stored {
                Ok(stored) => deliver(net, composer, payload, launch, stored.clone(), &upload.paths, outgoing),
                Err(e) => {
                    let background = launch.as_ref().map(|id| composer.background.contains(id));
                    composer.background.retain(|b| Some(b) != launch.as_ref());
                    failed.push((outgoing, e.clone(), background));
                }
            }
        }
        changed = true;
    }
    let mut opened = None;
    let composer = &mut s.ui.chat.composer;
    let mut i = 0;
    while i < composer.sends.len() {
        let Some(reply) = net.take_reply(composer.sends[i].0) else {
            i += 1;
            continue;
        };
        let (request, outgoing) = composer.sends.remove(i);
        let launch = composer.launches.iter().position(|(r, _)| *r == request).map(|at| composer.launches.remove(at).1);
        changed = true;
        if fanout::settle(&mut composer.fanout, &outgoing.key, reply.as_ref().map(|_| ()), true) {
            continue;
        }
        // A background launch stays where the user is.
        let quiet = launch.as_ref().is_some_and(|id| composer.background.contains(id));
        if let Some(id) = &launch {
            composer.background.retain(|b| b != id);
        }
        match (reply, launch) {
            (Ok(v), Some(thread_id)) if !quiet => opened = Some(v["threadId"].as_str().unwrap_or(&thread_id).to_string()),
            (Ok(_), _) => {}
            (Err(e), launch) => failed.push((outgoing, e, launch.map(|_| quiet))),
        }
        changed = true;
    }
    for (revision, thread, result) in queued_results {
        finish_queued_save(s, revision, &thread, result);
        changed = true;
    }
    for (outgoing, error, background) in failed {
        if !fanout::settle(&mut s.ui.chat.composer.fanout, &outgoing.key, Err(&error), false) {
            send_failed(s, outgoing, &error, background);
        }
    }
    changed |= fanout::finish(s);
    let Some(net) = s.src.net() else { return changed };
    changed |= menu::poll(&mut s.ui.chat.composer.mention, net);
    changed |= menu::sync_snapshot(s, false);
    if let Some(id) = opened {
        crate::panel::adopt(s, &id);
        s.navigate(Route::Thread(id));
        changed = true;
    }
    changed
}

/// Drafts on disk, as the web composer draft store persists them: each draft's prompt with its
/// pill ranges, attachments and context records. Empty drafts and queued-message edits
/// stay out.
fn stored(drafts: &HashMap<String, Draft>) -> Value {
    let mut out = serde_json::Map::new();
    for (key, d) in drafts {
        let blank = d.edit.text.trim().is_empty() && d.attachments.is_empty();
        if key.starts_with("queued-edit:") || key.starts_with("question:") || (blank && d.model.is_none() && d.runtime_mode.is_none() && d.interaction_mode.is_none() && d.effort.is_none() && d.options.is_empty()) {
            continue;
        }
        out.insert(key.clone(), stored_draft(d));
    }
    Value::Object(out)
}

/// `composerDraftHasUserContent`: something typed or attached, not just picked settings.
pub fn has_user_content(d: &Draft) -> bool {
    !d.edit.text.trim().is_empty() || !d.attachments.is_empty() || !d.contexts.is_empty()
}

/// Removes the draft at `key`, returning it as stored so `put_draft` can bring it back.
pub fn take_draft(s: &mut App, key: &str) -> Option<Value> {
    s.ui.chat.composer.drafts.remove(key).map(|d| stored_draft(&d))
}

/// Puts a taken draft back, unless a new one with content was started there since.
pub fn put_draft(s: &mut App, key: &str, stored: &Value) -> bool {
    if s.ui.chat.composer.drafts.get(key).is_some_and(has_user_content) {
        return false;
    }
    let Some(draft) = restored(&json!({ "draft": stored })).remove("draft") else { return false };
    s.ui.chat.composer.drafts.insert(key.to_owned(), draft);
    true
}

fn stored_draft(d: &Draft) -> Value {
    let pills: Vec<Value> = d.edit.pills().map(|(r, id)| json!([r.start, r.end, id])).collect();
    let contexts: Vec<&Value> = d.contexts.iter().filter(|c| d.edit.pills().any(|(_, id)| id == chips::pill_id(c))).collect();
    json!({
        "prompt": d.edit.text, "pills": pills, "attachments": d.attachments, "model": d.model,
        "runtimeMode": d.runtime_mode, "interactionMode": d.interaction_mode, "effort": d.effort, "contexts": contexts,
        "options": d.options, "createdAt": d.created_at,
        "codeLines": code_block::lines(&d.edit), "codeLangs": d.code_langs,
    })
}

const SEND_FAILED: &str = "Failed to send message.";

/// Shows a command's failure in the banner of `key`'s route.
fn watch(s: &mut App, request: u64, key: &str, fallback: &'static str) {
    s.ui.chat.composer.sends.push((request, Outgoing { key: key.to_owned(), draft: Value::Null, fallback }));
}

/// A failed send shows in its route's banner, and its draft comes back unless a new one was started.
/// `launch` is set for a new thread's launch: whether it went to the background.
fn send_failed(s: &mut App, outgoing: Outgoing, error: &Value, launch: Option<bool>) {
    let message = crate::shell::palette::error_message(error, outgoing.fallback);
    crate::chat::timeline::error_banner::set_local(s, &outgoing.key, Some(&message));
    if let Some(background) = launch
        && (background || draft_key(s, s.frame_route()) != outgoing.key)
    {
        launch_failed(s, &outgoing.key, background, &message);
    }
    if outgoing.draft.is_null() {
        return;
    }
    crate::chat::timeline::pending::drop_thread(s, &outgoing.key);
    let blank = s.ui.chat.composer.drafts.get(&outgoing.key).is_none_or(|d| d.edit.text.trim().is_empty() && d.attachments.is_empty());
    if blank && let Some(draft) = restored(&json!({"draft": outgoing.draft})).remove("draft") {
        s.ui.chat.composer.drafts.insert(outgoing.key, draft);
    }
}

/// Web's toast for a new thread that failed to start out of sight: in the background, or after
/// the user left its draft. "Open draft" returns to the restored draft.
fn launch_failed(s: &mut App, key: &str, background: bool, message: &str) {
    let title = if background { "Background task failed" } else { "Could not start thread" };
    let project = key.strip_prefix("home:").map(str::to_owned);
    let open: crate::shell::palette::ToastAction = (
        "Open draft".to_owned(),
        true,
        std::rc::Rc::new(move |s: &mut App, _: &mut rune::Tx| s.navigate(Route::Home { project_id: project.clone() })),
    );
    crate::shell::palette::toast_error_brief(s, title, Some(message));
    crate::shell::palette::set_toast_actions(s, vec![open]);
}

fn restored(v: &Value) -> HashMap<String, Draft> {
    let strings = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect::<Vec<_>>()).unwrap_or_default();
    let text = |v: &Value| v.as_str().map(str::to_owned);
    let mut out = HashMap::new();
    for (key, d) in v.as_object().into_iter().flatten() {
        let prompt = data::s(d, "prompt");
        let mut edit = TextEdit::new(prompt);
        let mut pills: Vec<(usize, usize, &str)> = d["pills"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p[0].as_u64()? as usize, p[1].as_u64()? as usize, p[2].as_str()?)))
            .filter(|(a, b, _)| a < b && *b <= prompt.len() && prompt.is_char_boundary(*a) && prompt.is_char_boundary(*b))
            .collect();
        // Last first, so earlier ranges stay where they were.
        pills.sort_by_key(|p| std::cmp::Reverse(p.0));
        for (a, b, id) in pills {
            edit.replace_with_pill(a..b, id, &prompt[a..b]);
        }
        let code: Vec<usize> = d["codeLines"].as_array().into_iter().flatten().filter_map(|i| Some(i.as_u64()? as usize)).collect();
        code_block::restore(&mut edit, &code);
        edit.set_caret(edit.text.len());
        edit.focused = false;
        let model = strings(&d["model"]);
        out.insert(
            key.clone(),
            Draft {
                edit,
                attachments: strings(&d["attachments"]),
                model: (model.len() == 2).then(|| (model[0].clone(), model[1].clone())),
                runtime_mode: text(&d["runtimeMode"]),
                interaction_mode: text(&d["interactionMode"]),
                effort: text(&d["effort"]),
                contexts: d["contexts"].as_array().cloned().unwrap_or_default(),
                options: d["options"].as_array().cloned().unwrap_or_default(),
                // Drafts stored before timestamps sort as the oldest.
                created_at: d["createdAt"].as_i64().unwrap_or(0),
                code_langs: strings(&d["codeLangs"]),
            },
        );
    }
    out
}

/// Stored drafts with the legacy shared "home" draft under `home` (its project's key), else dropped.
fn migrated(mut drafts: HashMap<String, Draft>, home: Option<&str>) -> HashMap<String, Draft> {
    if let (Some(draft), Some(home)) = (drafts.remove("home"), home) {
        drafts.entry(home.to_owned()).or_insert(draft);
    }
    drafts
}

/// Reads the stored drafts once the shell has loaded (so legacy drafts find their project), then
/// writes them back at most every 300 ms when they change. A draft already touched this session
/// wins over its stored copy.
fn persist(s: &mut App) -> bool {
    if s.ui.chat.composer.stored.is_none() && !s.state().shell_ready {
        return false;
    }
    let path = crate::settings::client::sibling_path("composer-drafts.json");
    // Drafts once shared one "home" key; that draft moves to the default project's, or goes.
    let legacy_home = crate::chat::home::default_project(s).map(|p| home_key(data::s(p, "id")));
    let composer = &mut s.ui.chat.composer;
    if composer.stored.is_none() {
        let disk = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let mut changed = false;
        for (key, draft) in disk.as_ref().map(|d| migrated(restored(d), legacy_home.as_deref())).unwrap_or_default() {
            let slot = composer.drafts.entry(key).or_default();
            if slot.edit.text.is_empty() && slot.attachments.is_empty() {
                let focused = slot.edit.focused;
                *slot = draft;
                slot.edit.focused = focused;
                changed = true;
            }
        }
        composer.stored = Some(stored(&composer.drafts).to_string());
        return changed;
    }
    let now = std::time::Instant::now();
    if composer.store_at.is_some_and(|at| now < at) {
        return false;
    }
    composer.store_at = Some(now + std::time::Duration::from_millis(300));
    let next = stored(&composer.drafts).to_string();
    if composer.stored.as_deref() != Some(next.as_str()) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, &next) {
            eprintln!("composer: saving drafts failed: {e}");
        }
        composer.stored = Some(next);
    }
    false
}

/// Keys inside the editor: the open menu's arrows, Return and Tab, Escape, and Shift+Tab for plan.
/// Escape never stops a turn; the stop button does (composerCommandKey).
fn on_key(s: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    crate::panel::note_key(e, tx);
    if dictation::on_key(s, e, tx.key_repeat()) { return true; }
    if s.ui.chat.composer.picker.open {
        return false;
    }
    if stash::on_key(s, e) {
        return true;
    }
    let answering = question_editor(s).is_some();
    let bound = SEND_COMMANDS.into_iter().find(|c| crate::panel::shortcut(s, e, c));
    if e.key == Key::Tab && e.mods.shift && bound.is_none() {
        if !answering && let Some(taken) = code_key(s, e) {
            return taken;
        }
        if !answering && list_edit(s, lists::outdent) {
            return true;
        }
        if !supports_plan(s) {
            return false;
        }
        toggle_plan(s);
        return true;
    }
    if let Some(m) = menu::open_menu(s).filter(|_| !asking(s)) {
        let count = menu::items(s, &m).len();
        let active = &mut s.ui.chat.composer.menu_active;
        match e.key {
            Key::Up if count > 0 && bound.is_none() => {
                *active = (*active + count - 1) % count;
                return true;
            }
            Key::Down if count > 0 && bound.is_none() => {
                *active = (*active + 1) % count;
                return true;
            }
            Key::Enter | Key::Tab if count > 0 && !e.mods.shift && bound.is_none() => {
                let i = (*active).min(count - 1);
                menu::choose(s, &m, i, tx);
                return true;
            }
            Key::Escape => {
                s.ui.chat.composer.menu_dismissed = Some(m.token.clone());
                return true;
            }
            _ => {}
        }
    }
    let plain = !e.mods.shift && !e.mods.cmd && !e.mods.alt && !e.mods.ctrl && !e.mods.logo;
    // Escape dismisses the suggestion so Tab moves focus again; Tab takes it (composerCommandKey).
    if !answering && bound.is_none() && suggestion::shown(s).is_some() {
        match e.key {
            Key::Escape => {
                suggestion::dismiss(s);
                return true;
            }
            Key::Tab if plain && !tx.key_repeat() => return suggestion::accept(s),
            _ => {}
        }
    }
    let thread = ctx(s).thread.map(|t| data::s(t, "id").to_owned());
    if tx.key_repeat() && bound.is_some() {
        return true;
    }
    match bound {
        Some("thread.steerQueuedMessage") => {
            if let Some(thread) = thread {
                crate::chat::timeline::queue::steer_next(s, &thread);
            }
            return true;
        }
        Some("thread.editQueuedMessage") if !answering => {
            return thread.is_some_and(|thread| crate::chat::timeline::queue::edit_latest(s, &thread));
        }
        Some("composer.sendAlternate" | "composer.sendBackground" | "composer.sendAndNewThread") if !answering => {
            send_with(s, bound == Some("composer.sendAlternate"), bound != Some("composer.sendAlternate"));
            return true;
        }
        _ => {}
    }
    if !answering && let Some(taken) = code_key(s, e) {
        return taken;
    }
    match e.key {
        Key::Enter if !answering && !e.mods.shift && !e.mods.alt && (e.mods.cmd || plain) => {
            let text = draft(s).map(|d| d.edit.text.as_str()).unwrap_or("");
            let shortcut = crate::settings::value(s, "sendShortcut");
            let shortcut = shortcut.as_str().unwrap_or("enter");
            let needs_mod = shortcut == "mod-enter" || (shortcut == "mod-enter-multiline" && text.contains('\n'));
            if plain && needs_mod {
                if !list_edit(s, lists::enter) {
                    draft_mut(s).edit.insert("\n");
                }
            } else if !tx.key_repeat() {
                send(s, false);
            }
            true
        }
        // A newline that does not send continues a Markdown list (composerCommandKey).
        Key::Enter if !answering && e.mods.shift && !e.mods.cmd && !e.mods.alt && !e.mods.ctrl => list_edit(s, lists::enter),
        Key::Up | Key::Down if plain && !answering => recall(s, e.key == Key::Up, tx.input_at_visual_edge() == Some(true)),
        Key::Escape if editing_run(s).is_some() => {
            cancel_queued_edit(s);
            true
        }
        Key::Tab if plain && !answering => list_edit(s, lists::indent),
        _ => false,
    }
}

/// Code block keys (ComposerPromptEditorTiptap's handleKeyDown): inside a block Enter ends it
/// after a closing fence, keeps the indent, or leaves the rest to the editor, and Tab indents;
/// Enter on a "```lang" line opens one when the composer is rich. Mod+Enter still sends. `None`
/// passes the key on.
fn code_key(s: &mut App, e: &KeyEvent) -> Option<bool> {
    if e.mods.cmd || e.mods.ctrl || !matches!(e.key, Key::Enter | Key::Tab) {
        return None;
    }
    // The plain editor (`richText` off) has no code blocks to open or edit.
    if !rich_text(s) {
        return None;
    }
    let d = draft_mut(s);
    if code_block::in_block(&d.edit) {
        return Some(if e.key == Key::Tab { code_block::indent(&mut d.edit, e.mods.shift) } else { code_block::close(&mut d.edit) || code_block::indented_newline(&mut d.edit) });
    }
    (e.key == Key::Enter && code_block::open(&mut d.edit, &mut d.code_langs)).then_some(true)
}

/// The Rich text composer setting.
fn rich_text(s: &App) -> bool {
    crate::settings::value(s, "composerRichTextEnabled") != false
}

/// Applies a list edit (`lists`) at the draft's caret; false when the caret is not in a list.
fn list_edit(s: &mut App, edit: fn(&str, usize, usize, &[std::ops::Range<usize>]) -> Option<lists::Edit>) -> bool {
    let d = draft_mut(s);
    let (start, end) = d.edit.range();
    if start != end {
        return false;
    }
    let pills: Vec<std::ops::Range<usize>> = d.edit.pills().map(|(range, _)| range).collect();
    let Some(edit) = edit(&d.edit.text, start, end, &pills) else { return false };
    for (from, to, with) in edit.changes.iter().rev() {
        d.edit.set_selection(*from, *to);
        d.edit.insert(with);
    }
    d.edit.set_caret(edit.caret);
    true
}

const SEND_COMMANDS: [&str; 5] = ["thread.steerQueuedMessage", "thread.editQueuedMessage", "composer.sendAlternate", "composer.sendBackground", "composer.sendAndNewThread"];

/// Whether the open route's prompt has the keys (`composerFocus`).
pub fn focused(s: &App) -> bool {
    s.ui.chat.composer.drafts.get(&active_key(s)).is_some_and(|d| d.edit.focused)
}

/// The composer's window-wide shortcuts (`modelPicker.toggle`, `composer.effort`,
/// `composer.mode`), which the web binds outside the terminal. Effort lives in the model picker.
pub fn shortcut(s: &mut App, e: &KeyEvent) -> bool {
    if side(s) {
        return chords(s, e);
    }
    // A chord outside a side chat's pane is the route composer's, overlays included.
    let owner = s.ui.chat.composer.owner.take();
    let taken = chords(s, e);
    if !taken {
        s.ui.chat.composer.owner = owner;
    }
    taken
}

fn chords(s: &mut App, e: &KeyEvent) -> bool {
    if !matches!(s.frame_route(), Route::Thread(_) | Route::Home { .. }) || crate::panel::terminal_active(s) || ctx(s).project.is_none() {
        return false;
    }
    if picker::step_provider(s, e) {
        return true;
    }
    // ChatView binds steering the next queued message outside the prompt too.
    if let Some(thread) = ctx(s).thread.map(|t| data::s(t, "id").to_owned())
        && crate::panel::shortcut(s, e, "thread.steerQueuedMessage")
    {
        crate::chat::timeline::queue::steer_next(s, &thread);
        return true;
    }
    // thread.stop only while the thread can be interrupted, so the chord falls through otherwise.
    if running(s) && crate::chat::can_operate(s) && crate::panel::shortcut(s, e, "thread.stop") {
        stop(s);
        return true;
    }
    if crate::panel::shortcut(s, e, "modelPicker.toggle") || crate::panel::shortcut(s, e, "composer.effort") {
        picker::toggle(s);
        return true;
    }
    // composer.mode opens Permissions: the footer chip's menu, else the picker's.
    if crate::panel::shortcut(s, e, "composer.mode") {
        if permissions_chip_shown(s) {
            s.ui.chat.composer.permissions_open = true;
        } else {
            picker::open_permissions(s);
        }
        return true;
    }
    if crate::panel::shortcut(s, e, "composer.increaseEffort") {
        step_effort(s, 1);
        return true;
    }
    if crate::panel::shortcut(s, e, "composer.decreaseEffort") {
        step_effort(s, -1);
        return true;
    }
    // A pending question has no prompt to set aside, so the shortcut only shows the stash.
    if crate::panel::shortcut(s, e, "composer.stash") {
        if asking(s) {
            stash::toggle(s);
        } else if editing_run(s).is_none() {
            stash::stash(s);
        }
        return true;
    }
    stash::on_key(s, e)
}

/// The prompt shows `PLACEHOLDER`, so a prompt suggestion may stand in for it.
fn placeholder_is_default(s: &App) -> bool {
    question_editor(s).is_none() && placeholder(s) == PLACEHOLDER
}

/// While an approval waits, the prompt says a message declines it (ChatComposer).
fn placeholder(s: &App) -> &'static str {
    let pending = approvals(s);
    if pending.is_empty() {
        if plan_follow_up(s).is_some() {
            return "Add feedback to refine the plan, or leave this blank to implement it";
        }
        if project_required(s) {
            return "Choose a project above to start a thread";
        }
        if no_provider(s) {
            return "Enable a provider in Settings to send a message";
        }
        PLACEHOLDER
    } else if crate::chat::timeline::requests::takes_feedback(&pending.iter().collect::<Vec<_>>()) {
        "Send feedback to decline this request"
    } else {
        "Send a message to decline and redirect the agent"
    }
}

/// The Labs "Plan mode" setting is on and the provider shows the toggle.
fn supports_plan(s: &App) -> bool {
    crate::settings::value(s, "planModeEnabled") == true
        && selection(s).and_then(|(i, _)| provider(s, &i).map(|p| p["showInteractionModeToggle"] == true)).unwrap_or(false)
}

pub fn view(s: &App, cx: &mut Cx<App>, t: &T, lane: &Lane) -> El {
    let empty = Draft::default();
    let d = draft(s).unwrap_or(&empty);
    let at = drawing(s);
    let suggested = suggestion::shown(s);
    // A pending question takes the editor for its own answer (ChatComposer's pending input).
    let field = if let Some(q) = question_editor(s).filter(|q| q.choice_only) {
        // The web disables the field; with nothing to type into, digits pick the options.
        text(q.placeholder).font(t.prompt).color(t.c.placeholder).w_full()
    } else if project_required(s) {
        text(placeholder(s)).font(t.prompt).color(t.c.placeholder).opacity(0.64).w_full().key("composer-editor")
    } else if let Some(q) = question_editor(s) {
        let key = q.key.clone();
        text_input(&q.edit, t.prompt)
            .key("composer-editor")
            .w_full()
            .color(t.c.foreground)
            .placeholder(q.placeholder, t.c.placeholder)
            .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
            .on_edit(move |s: &mut App| question::editor_edit(s, &key))
            .on_submit(act_tx(s, |s: &mut App, _: &mut Tx| question::advance(s)))
            .on_input_key(act_key(s, on_key))
            .on_input_change(act_tx(s, |s: &mut App, _: &mut Tx| question::on_editor_change(s)))
    } else {
        text_input(&d.edit, t.prompt)
            .key("composer-editor")
            .w_full()
            .color(t.c.foreground)
            .placeholder(suggested.clone().unwrap_or_else(|| placeholder(s).to_owned()), t.c.placeholder)
            .pill_style({
                let (contexts, notes) = (d.contexts.clone(), thread_notes(s, &d.contexts));
                move |id| chips::pill_style(id, &contexts, &notes)
            })
            .pill_help({
                let (contexts, notes) = (d.contexts.clone(), thread_notes(s, &d.contexts));
                move |id| chips::pill_help(id, &contexts, &notes)
            })
            .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
            .on_edit(move |s: &mut App| {
                let key = acting(s, at.clone(), |s| active_key(s));
                &mut s.ui.chat.composer.drafts.entry(key).or_default().edit
            })
            .on_submit(act_tx(s, |s: &mut App, _: &mut Tx| send(s, false)))
            .on_input_key(act_key(s, on_key))
            .on_input_paste({
                let at = drawing(s);
                move |s: &mut App, content: &rune::ClipboardContent, tx: &mut Tx| acting(s, at.clone(), |s| on_paste(s, content, tx))
            })
            .on_input_change(act_tx(s, |s: &mut App, _: &mut Tx| {
                typed(s);
                let d = draft_mut(s);
                chips::reconcile_files(&d.edit, &d.contexts, &mut d.attachments);
                reconcile_kept_files(s);
                s.ui.chat.composer.menu_active = 0;
                s.ui.chat.composer.stash.open = false;
                menu::refresh(s);
            }))
    };
    let code = code_block::header(s, t, d).filter(|_| rich_text(s) && question_editor(s).is_none() && !project_required(s));
    let mut editor = col().w_full().px(16.0).pt(if code.is_some() { 4.0 } else { 16.0 }).child(match &suggested {
        // The hint takes the suggestion with a click, as Tab does.
        Some(_) => row()
            .w_full()
            .gap(8.0)
            .child(auto_grow(field, 2, 8).grow(1.0).min_w(0.0))
            .child(
                crate::kit::kbd("\u{21e5} Tab", t)
                    .key(keyed(s, "composer-suggestion-hint"))
                    .role("button")
                    .label("Use suggested prompt")
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut App| {
                        suggestion::accept(s);
                    }),
            ),
        None => auto_grow(field, 2, 8),
    });
    if let Some(message) = length_error(s) {
        editor = editor.child(text(message).font(theme::TEXT_XS).color(t.c.destructive).wrap().w_full().pt(8.0).role("alert"));
    }

    let dropped = drawing(s);
    // The capture fly-in lands on the main composer, not a side chat's.
    let main = !side(s);
    let drop_key = active_key(s);
    let content = crate::desktop::capture::content_rect(cx);
    let mut body = col()
        .key(keyed(s, "composer"))
        .on_drawn_layout_tx(move |s: &mut App, rect, tx| {
            if main {
                s.ui.chat.composer.mention_drop_rect = Some((drop_key.clone(), rect));
                crate::desktop::capture::note_landing(rect, content);
            }
            tx.live_only();
        })
        .on_screen_layout(move |s: &mut App, rect: [f32; 4]| {
            if main {
                crate::desktop::capture::note_composer(s, rect);
            }
        })
        .on_drop_files(move |s: &mut App, files: &[std::path::PathBuf], _: &mut Tx| {
            acting(s, dropped.clone(), |s| add_files(s, files.iter().map(|p| p.display().to_string())))
        })
        .w_full().radius(radius::XL2).fill(composer_fill(t)).border(1.0, composer_outline(t)).padding(1.0).pb(11.0);
    if !t.dark {
        body = body.shadow(1.0, 2.0, Color::BLACK.alpha(0.05));
    }
    if editing_run(s).is_some() && !s.ui.chat.composer.editing_attachments.is_empty() {
        let mut chips = row().w_full().flex_wrap().gap(6.0).px(16.0).pt(12.0);
        for attachment in &s.ui.chat.composer.editing_attachments {
            let id = data::s(attachment, "id").to_owned();
            let name = data::s(attachment, "name");
            chips = chips.child(row().center_y().gap(6.0)
                .child(text(name).font(theme::TEXT_XS))
                .child(icon_button(t, &icons::X, &format!("Remove {name}"), false, t.c.muted_foreground)
                    .on_press(act(s, move |s: &mut App| {
                        if !send_busy(s) {
                            s.ui.chat.composer.editing_attachments.retain(|a| a["id"] != id);
                            let d = draft_mut(s);
                            let gone: Vec<Value> = d.contexts.iter().filter(|r| matches!(data::s(r, "kind"), "image" | "file") && data::s(r, "attachmentId") == id).cloned().collect();
                            for record in &gone {
                                chips::strip(&mut d.edit, record);
                            }
                            d.contexts.retain(|r| !gone.contains(r));
                        }
                    }))));
        }
        body = body.child(chips);
    }
    // While a question is open, its answer's files show instead of the draft's.
    let files_key = question::files_key(s).unwrap_or_else(|| active_key(s));
    if let Some(files) = s.ui.chat.composer.drafts.get(&files_key).map(|d| &d.attachments).filter(|f| !f.is_empty()) {
        body = body.child(attachment_chips(s, t, &files_key, files));
    }
    let folded = controls_folded(s, cx);
    let body = body.children(code).child(editor).children(dictation::indicator(s, t)).child(footer(s, t, folded));

    // The @ menu wins over the stash drawer (isStashMenuOpen && !composerMenuOpen).
    let menu = if asking(s) { None } else { menu::view(s, cx, t) };
    let mut stack = col().key(keyed(s, "composer-lane")).w(lane.width).pin(Some(lane.left), None, None, Some(bottom_inset(s, cx)));
    if let Some(menu) = menu {
        stack = stack.child(menu.mx(22.0).mb(-17.0));
    } else if let Some(stash) = stash::menu(s, t).filter(|_| owns(s)) {
        // Full width, so the inset is the wrapper's padding (margins would shift it).
        stack = stack.child(col().w_full().px(22.0).mb(-17.0).child(stash));
    }
    // A pending question sits directly above the composer, as on the web. The inset is padding
    // on a wrapper: a full-width child with margins would shift rather than shrink. A side
    // chat's composer docks its own thread's notices (SideChatPane's embedded ChatView).
    // On the draft hero web moves its notices below the composer (isDraftHeroState).
    let hero = matches!(s.frame_route(), Route::Home { .. });
    let detached = crate::add_to_machine::banner(s, t, true).filter(|_| hero);
    let docked = crate::chat::timeline::composer_requests(s, t)
        .or_else(|| plan::banner(s, t))
        .or_else(|| crate::add_to_machine::banner(s, t, false).filter(|_| !hero))
        .or_else(|| crate::chat::details::mismatch_banner(s, t));
    // The panel `/usage-limits` opened, which the web lists ahead of the branch notice.
    let docked = usage_limits::banner(s, cx, t).or(docked);
    let docked = banners::dock(s, cx, t, docked);
    // The stash tab rides the composer's right shoulder, beside anything docked there.
    let badge = stash::badge(s, t).filter(|_| !(s.ui.chat.composer.stash.open && owns(s)));
    match (docked, badge) {
        (Some(docked), None) => stack = stack.child(col().w_full().px(22.0).mb(-17.0).child(docked)),
        (Some(docked), Some(badge)) => {
            stack = stack.child(row().w_full().px(22.0).mb(-17.0).gap(8.0).items_end().child(col().grow(1.0).shrink().min_w(0.0).child(docked)).child(badge));
        }
        (None, Some(badge)) => stack = stack.child(row().w_full().px(22.0).mb(-17.0).child(spacer()).child(badge)),
        (None, None) => {}
    }
    let strip = if side(s) { None } else { crate::chat::details::strip::view(s, t) };
    stack.child(body).children(strip).children(detached.map(|banner| col().w_full().pt(16.0).child(banner)))
}

/// The composer's own overlays (the model picker), attached after the body so they draw above.
/// While a side chat's composer was used last they open beside it instead (`overlays_for`).
pub fn overlays(s: &App, cx: &mut Cx<App>, t: &T) -> Vec<El> {
    let mut layers = if side_owner(s).is_some() { Vec::new() } else { overlay_layers(s, cx, t) };
    layers.extend(chips::citation_popover(s, t));
    layers.extend(banners::notice_popover(s, cx, t));
    usage_limits::overlay(s, t, &mut layers);
    system_banners::overlays(s, t, &mut layers);
    file_preview::overlay(s, t, &mut layers);
    layers
}

/// Side chat `side`'s composer (SideChatPane's embedded ChatView): the route's composer, writing
/// into that thread.
pub fn view_for(s: &App, cx: &mut Cx<App>, t: &T, lane: &Lane, side: &str) -> El {
    within(s, Some(side.to_owned()), || view(s, cx, t, lane))
}

/// Side chat `side`'s composer overlays, while its composer was the one used last, and its
/// quote chip popovers.
pub fn overlays_for(s: &App, cx: &mut Cx<App>, t: &T, side: &str) -> Vec<El> {
    within(s, Some(side.to_owned()), || {
        let mut layers = if side_owner(s) == Some(side) { overlay_layers(s, cx, t) } else { Vec::new() };
        layers.extend(chips::citation_popover(s, t));
        layers
    })
}

/// Composer chords pressed inside side chat `side`'s pane (useChatShortcuts' embedded composer).
pub fn side_shortcut(s: &mut App, side: &str, e: &KeyEvent, repeat: bool) -> bool {
    acting(s, Some(side.to_owned()), |s| dictation::on_key(s, e, repeat) || shortcut(s, e))
}

fn overlay_layers(s: &App, cx: &mut Cx<App>, t: &T) -> Vec<El> {
    let mut layers = picker::view(s, cx, t);
    let c = &s.ui.chat.composer;
    // A folded footer keeps Permissions in its overflow menu, so composer.mode lands there too.
    if (c.more_open || c.permissions_open) && controls_folded(s, cx) {
        layers.push(more_menu(s, t).modal(true, act(s, |s: &mut App| {
            s.ui.chat.composer.more_open = false;
            s.ui.chat.composer.permissions_open = false;
        })));
    } else if s.ui.chat.composer.permissions_open {
        let (menu_key, anchor) = (keyed(s, "composer-permissions-menu"), keyed(s, "composer-permissions"));
        let menu = picker::runtime_menu(s, t, &runtime_mode_options(s), &effective_runtime_mode(s), &menu_key, &anchor, rune::Align::Start);
        layers.push(menu.modal(true, act(s, |s: &mut App| s.ui.chat.composer.permissions_open = false)));
    }
    layers.extend(chip_details(s, t));
    layers.extend(context::popover(s, t));
    layers.extend(code_block::menu(s, t));
    layers
}

/// A context chip's details while the caret rests against it (a click on a chip lands the caret
/// on its edge), above the composer as web's chip popover opens above the chip.
fn chip_details(s: &App, t: &T) -> Option<El> {
    if s.ui.chat.composer.picker.open || menu::open_menu(s).is_some() {
        return None;
    }
    let d = draft(s)?;
    if let Some(name) = skill_at_caret(d) {
        let card = crate::chat::timeline::chip::skill_card(s, t, name);
        return Some(card.anchored(&keyed(s, "composer"), rune::Side::Top, rune::Align::Start, 8.0));
    }
    let record = chip_at_caret(d)?;
    let card = crate::chat::timeline::chip::card(t, record, None);
    Some(card.anchored(&keyed(s, "composer"), rune::Side::Top, rune::Align::Start, 8.0))
}

/// The skill whose pill the caret touches (SkillChipPopover).
fn skill_at_caret(d: &Draft) -> Option<&str> {
    if !d.edit.focused || d.edit.anchor != d.edit.focus {
        return None;
    }
    let caret = d.edit.focus;
    d.edit.pills().find(|(r, _)| r.start == caret || r.end == caret).and_then(|(_, id)| id.strip_prefix(chips::SKILL))
}

/// A prompt with a queued picture's chip in its text; the picture's path.
fn image_chip_scene(s: &mut App) -> String {
    on_replay_showcase(s);
    let dir = std::env::temp_dir().join("s5-scene-image-chip");
    let _ = std::fs::create_dir_all(&dir);
    let shot = dir.join("checkout-total.png");
    let gradient = image::RgbaImage::from_fn(640, 400, |x, y| image::Rgba([200, (x * 255 / 640) as u8, (y * 255 / 400) as u8, 255]));
    let _ = image::DynamicImage::ImageRgba8(gradient).save(&shot);
    let shot = shot.display().to_string();
    set_text(s, "Why does the total overflow in");
    add_files(s, [shot.clone()]);
    draft_mut(s).edit.insert("on narrow screens?");
    s.ui.chat.composer.thumbs.load_now(&shot);
    shot
}

/// A prompt with a queued file's chip in its text, beside an image's.
fn file_chip_scene(s: &mut App) {
    let shot = image_chip_scene(s);
    let notes = std::path::Path::new(&shot).with_file_name("overflow-repro.log");
    let _ = std::fs::write(&notes, "total: 1,234,567.89 overflowed its column at 320px\n");
    draft_mut(s).edit.insert(" The log is ");
    add_files(s, [notes.display().to_string()]);
}

/// ComposerFilePreviewDialog over a queued file `name` holding `contents`.
fn file_preview_scene(s: &mut App, name: &str, contents: impl AsRef<[u8]>) {
    on_replay_showcase(s);
    let dir = std::env::temp_dir().join("s5-scene-attachments");
    let path = dir.join(name);
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(&path, contents);
    }
    let path = path.display().to_string();
    draft_mut(s).attachments = vec![path.clone()];
    file_preview::scene(s, active_key(s), path);
}

/// The record of the chip the caret touches, for the kinds whose details have a body.
fn chip_at_caret(d: &Draft) -> Option<&Value> {
    if !d.edit.focused || d.edit.anchor != d.edit.focus {
        return None;
    }
    let caret = d.edit.focus;
    let (_, id) = d.edit.pills().find(|(r, _)| r.start == caret || r.end == caret)?;
    let record = d.contexts.iter().find(|r| chips::pill_id(r) == id)?;
    matches!(data::s(record, "kind"), "terminal" | "element" | "preview-annotation" | "review-comment").then_some(record)
}

fn composer_fill(t: &T) -> Color {
    if t.dark { t.c.surface_raised } else { t.c.card }
}

fn composer_outline(t: &T) -> Color {
    if t.dark { Color::WHITE.alpha(0.05) } else { Color::BLACK.alpha(0.08) }
}

/// The permissions chip shows only while the thread differs from the default (accessDisplay),
/// and not while a new thread's context strip names them (`permissionsShownInStrip`).
fn permissions_chip_shown(s: &App) -> bool {
    let mode = effective_runtime_mode(s);
    !mode.is_empty() && mode != default_runtime_mode(s) && !permissions_in_strip(s)
}

fn permissions_in_strip(s: &App) -> bool {
    !side(s) && ctx(s).thread.is_none() && crate::chat::details::strip::shown(s)
}

/// ComposerContextPermissions: a new thread's strip ends with its permissions, default or not.
pub(crate) fn strip_permissions(s: &App, t: &T) -> Option<El> {
    if !permissions_in_strip(s) {
        return None;
    }
    let mode = effective_runtime_mode(s);
    let (_, label, _, glyph) = RUNTIME_MODES.iter().find(|m| m.0 == mode).copied().unwrap_or(RUNTIME_MODES[0]);
    let color = if t.dark { t.c.muted_foreground } else { t.c.foreground.alpha_mul(0.7) };
    let shortcut = crate::shell::palette::shortcut_label(s, "composer.mode");
    Some(
        row()
            .key(keyed(s, "composer-permissions"))
            .h(24.0)
            .px(7.0)
            .gap(6.0)
            .center_y()
            .shrink()
            .min_w(0.0)
            .radius(theme::layout::CONTROL_RADIUS)
            .hover(t.c.accent)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(format!("Permissions: {label}"))
            .help(if shortcut.is_empty() { "Permissions".to_owned() } else { format!("Permissions · {shortcut}") })
            .expanded(s.ui.chat.composer.permissions_open)
            .child(icon(glyph, 12.0).color(color))
            .child(text(label).font(theme::TEXT_XS).color(color).single_line().truncate().max_w(240.0).shrink().min_w(0.0))
            .on_press(act(s, |s: &mut App| s.ui.chat.composer.permissions_open = !s.ui.chat.composer.permissions_open)),
    )
}

/// The model chip's name: the model's short name where it has one.
fn chip_name(s: &App, instance: &str, model: &str) -> String {
    provider(s, instance)
        .and_then(|p| p["models"].as_array()?.iter().find(|m| data::s(m, "slug") == model).map(|m| data::s(m, "shortName").to_owned()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| model_name(s, instance, model))
}

/// The label of `d`'s chosen option (getProviderOptionCurrentLabel).
fn option_label(s: &App, d: &Value) -> Option<String> {
    let value = option_value(s, d);
    d["options"].as_array()?.iter().find(|o| o["id"] == value).map(|o| data::s(o, "label").to_owned()).filter(|l| !l.is_empty())
}

/// What follows the model name on its chip (describeComposerEffort): the effort word or bars,
/// a bolt for Fast, and the context window.
fn chip_suffix(s: &App, t: &T) -> Vec<El> {
    let mut out = Vec::new();
    let prompt = draft(s).map(|d| d.edit.text.as_str()).unwrap_or("");
    let injected = effort_descriptor(s).is_some_and(|d| d["promptInjectedValues"].as_array().is_some_and(|v| v.iter().any(|x| x == "ultrathink")));
    let word = |label: String| text(label).font(theme::SM_MEDIUM).color(t.c.muted_foreground).truncate().max_w(96.0);
    if injected && mentions_ultrathink(prompt) {
        out.push(word("Ultrathink".to_owned()));
    } else {
        // The level's name, or bars when Appearance's effort display says so; named levels such
        // as Max keep their name.
        let bars_setting = crate::settings::value(s, "effortDisplay") == "bars";
        let effort = effort(s).and_then(|e| {
            let (_, options) = effort_options(s)?;
            let label = options.iter().find(|o| data::s(o, "id") == e).map(|o| data::s(o, "label").to_owned())?;
            Some(match effort_bars(&options, &e).filter(|_| bars_setting) {
                Some((count, filled)) => effort_glyph(count, filled, t.c.muted_foreground),
                None => word(label),
            })
        });
        // A reasoning switch reads "Thinking On" (describeComposerEffort).
        let switch = || {
            let d = reasoning_control(s).filter(|d| data::s(d, "type") == "boolean")?;
            Some(word(format!("{} {}", data::s(&d, "label"), if option_value(s, &d) == true { "On" } else { "Off" })))
        };
        out.extend(effort.or_else(switch));
    }
    let speed = speed_descriptor(s).and_then(|d| {
        if data::s(&d, "type") == "boolean" {
            (option_value(s, &d) == true).then_some("Fast mode on")
        } else {
            option_label(s, &d).and_then(|l| if l == "Ultrafast" { Some("Ultrafast mode on") } else if l == "Fast" { Some("Fast mode on") } else { None })
        }
    });
    if let Some(speed) = speed {
        out.push(icon(&icons::ZAP, 14.0).color(t.c.muted_foreground).label(speed));
    }
    if let Some(window) = descriptors(s).iter().find(|d| data::s(d, "id") == "contextWindow").and_then(|d| option_label(s, d)) {
        out.push(text(window).font(theme::TEXT_XS).color(t.c.muted_foreground).truncate().max_w(96.0));
    }
    out
}

/// Without a provider to send to, the model chip's place offers provider setup.
fn provider_unavailable(s: &App, t: &T) -> El {
    let setup = providers(s)
        .iter()
        .any(|p| data::s(p, "driver") == "antigravity" || p["setup"]["canAuthenticate"] == true || p["setup"]["canInstall"] == true);
    let label = if setup { "Open provider settings" } else { "No provider available" };
    let control = control(t, &icons::CIRCLE_ALERT, label, t.c.foreground.alpha_mul(0.8)).key("composer-provider-unavailable").role("button");
    if setup { control.on_press(|s: &mut App| s.navigate(Route::Settings("providers".into()))) } else { control.opacity(0.64) }
}

/// The footer around the model chip and the mode block: its padding, Attach, and the gaps.
const FOOTER_CHROME: f32 = 2.0 + 16.0 + 28.0 + 3.0 * 8.0 + 2.0 * 2.0;

/// The mode block's width: the permissions chip and the Build/Plan toggle, as `control` lays
/// them out (16-point icon, 6-point gap, 8-point sides).
fn mode_block_width(s: &App) -> f32 {
    let label = |l: &str| rune::text::measure(l, &[], theme::SM_MEDIUM, None).0 + 16.0 + 6.0 + 16.0;
    let mut w = 0.0;
    if permissions_chip_shown(s) {
        let mode = effective_runtime_mode(s);
        w += label(RUNTIME_MODES.iter().find(|m| m.0 == mode).map_or(RUNTIME_MODES[0].1, |m| m.1)) - 2.0;
    }
    if supports_plan(s) {
        w += label(if interaction_mode(s) == "plan" { "Plan" } else { "Build" });
    }
    w
}

/// resolveComposerControlsOwnership's overflow: the mode block folds into one menu when it no
/// longer fits beside the model chip and the send side.
fn folds_mode_block(composer_w: f32, fixed_w: f32, mode_w: f32) -> bool {
    mode_w > 0.0 && FOOTER_CHROME + fixed_w + mode_w > composer_w
}

/// The footer is too narrow for its mode block, measured on the last layout.
fn controls_folded(s: &App, cx: &mut Cx<App>) -> bool {
    let Some(width) = cx.layout_with(&keyed(s, "composer"), |r| r[2]) else { return false };
    let chip = cx.layout_with(&keyed(s, "composer-model-chip"), |r| r[2]).unwrap_or(0.0);
    let right = cx.layout_with(&keyed(s, "composer-footer-right"), |r| r[2]).unwrap_or(32.0);
    folds_mode_block(width, chip + right, mode_block_width(s))
}

/// CompactComposerControlsMenu: Chat or Plan, then Permissions.
fn more_menu(s: &App, t: &T) -> El {
    let mut menu = picker::menu_card(t, "composer-more-menu").anchored(&keyed(s, "composer-more"), rune::Side::Top, rune::Align::Start, 4.0);
    let heading = |label: &str| text(label.to_owned()).font(theme::XS_MEDIUM).color(t.c.muted_foreground).px(8.0).pt(6.0).pb(4.0);
    if supports_plan(s) {
        menu = menu.child(heading("Mode"));
        let current = interaction_mode(s);
        for (mode, label) in [("default", "Chat"), ("plan", "Plan")] {
            let mut item = row()
                .key(format!("composer-more-{mode}"))
                .w_full()
                .h(32.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(radius::MD)
                .hover(t.c.accent)
                .cursor(Cursor::Pointer)
                .role("menuitemradio")
                .child(text(label).font(theme::TEXT_SM).color(t.c.foreground))
                .child(spacer())
                .on_press(act(s, move |s: &mut App| {
                    if interaction_mode(s) != mode {
                        set_interaction_mode(s, mode);
                    }
                    s.ui.chat.composer.more_open = false;
                }));
            if (current == "plan") == (mode == "plan") {
                item = item.child(icon(&icons::CHECK, 14.0).color(t.c.foreground));
            }
            menu = menu.child(item);
        }
    }
    if permissions_chip_shown(s) {
        if supports_plan(s) {
            menu = menu.child(el().w_full().h(1.0).my(4.0).fill(t.c.border));
        }
        menu = menu.child(heading("Permissions")).children(picker::runtime_rows(s, t, &runtime_mode_options(s), &effective_runtime_mode(s)));
    }
    menu
}

/// [attach] … [model][permissions][Build/Plan] [meter][send] (ChatComposer's footer). A narrow
/// footer folds permissions and Build/Plan into "More composer controls".
fn footer(s: &App, t: &T, folded: bool) -> El {
    let mut controls = row().gap(2.0).center_y().shrink().min_w(0.0);
    if no_provider(s) {
        controls = controls.child(provider_unavailable(s, t));
    } else if let Some((instance, model)) = selection(s) {
        let driver = provider(s, &instance).map(|p| data::s(p, "driver").to_string()).unwrap_or_default();
        // Several models read "A, B, N more", every name in the tooltip (ProviderModelPicker).
        let multiple = fanout::chip_label(s);
        let name = multiple.as_ref().map_or_else(|| chip_name(s, &instance, &model), |(shown, _)| shown.clone());
        let mut chip = row()
            .key(keyed(s, "composer-model-chip"))
            .h(28.0)
            .px(9.0)
            .gap(6.0)
            .center_y()
            .radius(theme::layout::CONTROL_RADIUS)
            .hover(t.c.accent)
            .cursor(Cursor::Pointer)
            .label(multiple.as_ref().map_or_else(|| model_name(s, &instance, &model), |(_, all)| all.clone()))
            .child(provider_icon(t, &driver, 16.0))
            .child(text(name).font(theme::SM_MEDIUM).color(t.c.foreground.alpha_mul(0.8)).truncate().max_w(224.0))
            .children(if multiple.is_some() { Vec::new() } else { chip_suffix(s, t) })
            .on_press(act(s, picker::toggle));
        if let Some((_, all)) = multiple {
            chip = chip.help(all);
        }
        controls = controls.child(chip);
    }
    if folded {
        controls = controls.child(
            icon_button(t, &icons::ELLIPSIS, "More composer controls", s.ui.chat.composer.more_open, t.c.foreground.alpha_mul(0.8))
                .key(keyed(s, "composer-more"))
                .on_press(act(s, |s: &mut App| s.ui.chat.composer.more_open = !s.ui.chat.composer.more_open)),
        );
    }
    if permissions_chip_shown(s) && !folded {
        let mode = effective_runtime_mode(s);
        let (_, label, description, glyph) = RUNTIME_MODES.iter().find(|m| m.0 == mode).copied().unwrap_or(RUNTIME_MODES[0]);
        controls = controls.child(
            control(t, glyph, label, t.c.foreground.alpha_mul(0.8))
                .pl(6.0)
                .key(keyed(s, "composer-permissions"))
                .role("button")
                .label(format!("Permissions: {label}"))
                .help(format!("Permissions: {label}. {description}"))
                .on_press(act(s, |s: &mut App| s.ui.chat.composer.permissions_open = !s.ui.chat.composer.permissions_open)),
        );
    }
    if supports_plan(s) && !folded {
        let (glyph, label, help) = if interaction_mode(s) == "plan" {
            (&icons::PENCIL_RULER, "Plan", "Plan mode. Click to return to normal build mode")
        } else {
            (&icons::BOT, "Build", "Default mode. Click to enter plan mode")
        };
        controls = controls.child(control(t, glyph, label, t.c.foreground.alpha_mul(0.8)).key("composer-interaction-mode").help(help).on_press(act(s, toggle_plan)));
    }
    let right = row().key(keyed(s, "composer-footer-right")).h(28.0).gap(8.0).center_y().children(context::meter(s, t)).children(dictation::button(s, t)).child(primary_action(s, t));
    // A question's answer takes files only while it takes a typed answer.
    let attach = (!asking(s) || question::takes_files(s)).then(|| {
        let at = drawing(s);
        icon_button(t, &icons::PAPERCLIP, "Attach files", false, t.c.muted_foreground).key("composer-attach").on_press_tx(move |_: &mut App, tx| attach(tx, at.clone()))
    });
    row().w_full().px(8.0).pt(10.0).gap(8.0).center_y().children(attach).child(spacer()).child(controls).child(right)
}

/// resolveEffortGlyph over the selectable levels: `(bars, filled)`, or `None` when the level is
/// named instead (Max, Ultracode) or the scale has fewer than 2 or more than 7 levels.
fn effort_bars(options: &[Value], current: &str) -> Option<(usize, usize)> {
    const NAMED: [&str; 2] = ["ultracode", "max"];
    if NAMED.contains(&current) {
        return None;
    }
    let levels: Vec<&str> = options.iter().map(|o| data::s(o, "id")).filter(|id| !NAMED.contains(id)).collect();
    if !(2..=7).contains(&levels.len()) {
        return None;
    }
    let off = matches!(levels[0], "off" | "none");
    let index = levels.iter().position(|id| *id == current)?;
    Some((levels.len() - usize::from(off), if off { index } else { index + 1 }))
}

/// EffortGlyph: rising 2-point bars on a 4-point step, their base 2 points above a 14-point box.
fn effort_glyph(count: usize, filled: usize, color: Color) -> El {
    let max_bar = 12.0;
    let step = ((max_bar / 2.0 / (count.max(2) - 1) as f32).round()).max(1.0);
    row().h(14.0).pb(2.0).gap(2.0).items_end().a11y_hidden().children((0..count).map(|i| {
        let h = max_bar - (count - 1 - i) as f32 * step;
        el().w(2.0).h(h).fill(if i < filled { color } else { color.alpha_mul(0.4) })
    }))
}

fn primary_action(s: &App, t: &T) -> El {
    if dictation::blocks_send(s) {
        return icon_button(t, &icons::ARROW_UP, "Send after dictation", true, t.c.foreground)
            .on_press(act(s, |s| send(s, false)));
    }
    if asking(s) {
        let stop = running(s).then(|| stop_button(s, t, 28.0));
        if let Some(actions) = question::actions(s, t, stop) {
            return actions;
        }
    }
    let typed = draft(s).is_some_and(|d| !d.edit.text.trim().is_empty());
    let resume = show_resume(s);
    // With nothing typed, Resume wins over Implement (showPlanFollowUpPrompt && !canResume).
    if typed || !resume {
        if let Some(action) = plan::action(s, t, typed) {
            return action;
        }
    }
    let has_kept = editing_run(s).is_some() && !s.ui.chat.composer.editing_attachments.is_empty();
    let sendable = !rewinding(s) && crate::add_to_machine::send_block(s).is_none()
        && (has_kept || draft(s).is_some_and(|d| !d.edit.text.trim().is_empty() || !d.attachments.is_empty()));
    if running(s) && !sendable && editing_run(s).is_none() {
        return stop_button(s, t, 32.0);
    }
    // A send to a cold Claude session compacts first; the toggle keeps the history instead.
    let compaction = (!resume && editing_run(s).is_none()).then(|| context::resume_compaction(s)).flatten();
    let button = send_button(s, t, sendable, resume, compaction.filter(|_| !keeps_full_history(s)));
    match compaction {
        Some(tokens) => row().gap(8.0).center_y().child(context::compact_toggle(s, t, tokens)).child(button),
        None => button,
    }
}

/// The red stop button; 28 points beside a pending question's actions.
fn stop_button(s: &App, t: &T, size: f32) -> El {
    let b = el()
        .key("composer-stop")
        .size(size, size)
        .center()
        .radius(radius::FULL)
        .fill(t.c.destructive.alpha_mul(0.9))
        .label("Stop generation")
        .help("Interrupt")
        .child(el().size(8.0, 8.0).radius(1.5).fill(Color::WHITE));
    if crate::chat::can_operate(s) { b.hover(t.c.destructive).cursor(Cursor::Pointer).on_press(act(s, stop)) } else { b.opacity(0.64) }
}

/// The send button (ComposerPrimaryActions): its glyph and tooltip follow what a click does.
/// `compacting`: the tokens this send compacts first.
fn send_button(s: &App, t: &T, sendable: bool, resume: bool, compacting: Option<f64>) -> El {
    let editing = editing_run(s).is_some();
    let (mode, alternate) = (mode_for(s, false), mode_for(s, true));
    let busy = send_busy(s);
    let label = match (resume, editing, mode) {
        (true, ..) => "Resume thread",
        (_, true, _) => "Update queued message",
        _ if compacting.is_some() => "Compact and send",
        (.., "queue") => "Queue message",
        (.., "steer") => "Steer message",
        _ => "Submit message",
    };
    let status = if disconnected(s) || no_provider(s) || project_required(s) {
        Some("Environment disconnected".to_owned())
    } else if let Some(reason) = send_block(s) {
        Some(reason)
    } else if busy {
        Some(if editing { "Updating queued message" } else { "Submitting message" }.to_owned())
    } else {
        None
    };
    // Mod-click (or the sendAlternate shortcut) sends the other way while a turn runs.
    let help = status.clone().unwrap_or_else(|| {
        if let Some(tokens) = compacting {
            format!("Summarize {} tokens of history, then send", context::tokens(tokens))
        } else if !resume && !editing && mode != alternate {
            let key = if cfg!(target_os = "macos") { "\u{2318}" } else { "Ctrl" };
            let shortcut = crate::shell::palette::shortcut_label(s, "composer.sendAlternate");
            let or = if shortcut.is_empty() { String::new() } else { format!(" or {shortcut}") };
            format!("Click to {mode}, {key}-click{or} to {alternate}")
        } else {
            label.to_owned()
        }
    });
    let enabled = !busy && status.is_none() && (sendable || resume);
    let (bg, fg) = if enabled { (t.c.message_action, t.c.message_action_foreground) } else { (t.c.foreground.alpha_mul(0.12), t.c.muted_foreground) };
    let glyph = if busy {
        crate::kit::Spinner::new().size("sm").build(&crate::kit::theme(t))
    } else if resume {
        icon(&icons::PLAY, 16.0).color(fg)
    } else if editing {
        icon(&icons::CHECK, 16.0).color(fg)
    } else if running(s) {
        icon(if mode == "queue" { &icons::LIST_PLUS } else { &icons::CORNER_UP_RIGHT }, 16.0).color(fg)
    } else {
        icon(&icons::ARROW_UP, 14.0).color(fg)
    };
    let b = el().key("composer-send").size(32.0, 32.0).center().radius(radius::FULL).fill(bg).label(status.unwrap_or_else(|| label.to_owned())).help(help).child(glyph);
    match (enabled, resume) {
        (false, _) => b,
        (true, true) => b.hover(t.c.message_action_hover).cursor(Cursor::Pointer).on_press(act(s, self::resume)),
        (true, false) => b.hover(t.c.message_action_hover).cursor(Cursor::Pointer).on_press_tx(act_tx(s, |s: &mut App, tx: &mut Tx| send(s, tx.mods().cmd))),
    }
}

/// A chip per queued file (ComposerAttachmentStrip): its name and size, "Attach again" once it
/// is gone from disk (a picked file of that name takes its place), or "Remove to send" when it
/// can no longer be sent.
fn attachment_chips(s: &App, t: &T, key: &str, paths: &[String]) -> El {
    let mut chips = row().flex_wrap().gap(6.0).px(12.0).pt(12.0);
    let remove = |i: usize| {
        let (key, path) = (key.to_owned(), paths[i].clone());
        move |s: &mut App| remove_attachment(s, &key, &path)
    };
    // Images first, as tiles (ComposerAttachmentMediaRow), then the file chips.
    let mut tiles = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let name = attachments::file_name(path);
        if attachments::is_image(&name) && matches!(attachments::status(path), attachments::Status::Ready(_)) {
            tiles.push(image_tile(s, t, i, path, &name).child(
                el().pin(None, Some(4.0), Some(4.0), None)
                    .size(20.0, 20.0)
                    .center()
                    .radius(radius::FULL)
                    .fill(Color::BLACK.alpha(0.6))
                    .hover(Color::BLACK.alpha(0.8))
                    .cursor(Cursor::Pointer)
                    .label(format!("Remove {name}"))
                    .child(icon(&icons::X, 12.0).color(Color::WHITE))
                    .on_press(remove(i)),
            ));
        }
    }
    chips = chips.children(tiles);
    for (i, path) in paths.iter().enumerate() {
        let name = attachments::file_name(path);
        let status = attachments::status(path);
        if attachments::is_image(&name) && matches!(status, attachments::Status::Ready(_)) {
            continue;
        }
        let (ink, help) = match &status {
            attachments::Status::Ready(_) => (t.c.muted_foreground, path.clone()),
            attachments::Status::Reattach => (t.c.destructive, path.clone()),
            attachments::Status::Remove(why) => (t.c.destructive, why.clone()),
        };
        // A video that can still be read opens in the lightbox (expandVideo).
        let video = attachments::mime_type(&name).starts_with("video/") && matches!(status, attachments::Status::Ready(_));
        let size = match status {
            attachments::Status::Ready(bytes) => format!(", {}", attachments::format_size(bytes)),
            _ => String::new(),
        };
        let mut detail = text(attachments::status_label(&status)).font(theme::TEXT_XS).color(ink);
        if status == attachments::Status::Reattach {
            let at = drawing(s);
            detail = detail.cursor(Cursor::Pointer).role("button").on_press_tx(move |_: &mut App, tx| attach(tx, at.clone()));
        }
        let chip = row()
                .key(format!("composer-attachment-{i}"))
                .h(28.0)
                .pl(8.0)
                .pr(4.0)
                .gap(6.0)
                .center_y()
                .radius(theme::layout::CONTROL_RADIUS)
                .fill(t.c.foreground.alpha_mul(0.06))
                .help(help)
                .label(format!("{} attachment, {name}{size}", if video { "Preview video" } else { "File" }))
                .child(icon(if video { &icons::FILM } else { &icons::FILE }, 14.0).color(ink))
                .child(text(name.clone()).font(theme::XS_MEDIUM).color(t.c.foreground.alpha_mul(0.8)).truncate().max_w(180.0))
                .child(detail)
                .child(
                    el().size(20.0, 20.0)
                        .center()
                        .radius(radius::SM)
                        .hover(t.c.accent)
                        .cursor(Cursor::Pointer)
                        .label(format!("Remove {name}"))
                        .child(icon(&icons::X, 12.0).color(t.c.muted_foreground))
                        .on_press(remove(i)),
                );
        chips = chips.child(if video {
            let path = path.clone();
            chip.role("button").cursor(Cursor::Pointer).on_press(move |s: &mut App| crate::chat::timeline::media::preview_local_video(s, &path))
        } else if matches!(status, attachments::Status::Ready(_)) {
            let (key, path) = (key.to_owned(), path.clone());
            chip.role("button").cursor(Cursor::Pointer).on_press(move |s: &mut App| file_preview::open(s, key.clone(), path.clone()))
        } else {
            chip
        });
    }
    chips
}

/// A queued image's 64-point tile (ComposerImageThumbnail): its thumbnail cropped to fill, or its
/// name while the thumbnail decodes or when it can't.
fn image_tile(s: &App, t: &T, i: usize, path: &str, name: &str) -> El {
    let thumb = s.ui.chat.composer.thumbs.get(path);
    // A snapshot's tile is wider, with its app and window along the bottom (SNAP_SHOT_ATTACHMENT_FRAME_CLASS).
    let snapshot = thumb.and_then(|th| th.source.as_ref()).filter(|source| crate::chat::snapshot::is_snapshot(source));
    let (w, h) = if snapshot.is_some() { (208.0, 112.0) } else { (64.0, 64.0) };
    let tile = el()
        .key(format!("composer-attachment-{i}"))
        .size(w, h)
        .radius(radius::LG)
        .border(1.0, t.c.border.alpha_mul(0.8))
        .fill(t.c.background)
        .clip_rounded(radius::LG)
        .help(path.to_owned());
    let tile = match thumb.filter(|th| !th.failed() && th.pixels.size().0 > 0) {
        Some(th) => tile.label(name.to_owned()).child(el().w_full().h_full().pixels_fit(&th.pixels, rune::SurfaceFit::Fill)),
        None => tile.center().px(4.0).child(text(name.to_owned()).font(theme::TEXT_2XS).color(t.c.secondary_label).truncate()),
    };
    tile.children(snapshot.map(|source| crate::chat::snapshot::overlay(s, source, format!("composer-snapshot-contents-{i}"))))
}

/// Any file: a filter list would narrow the macOS picker to its types.
/// Picked files join the draft of the composer that asked (`at`, a side chat's or the route's).
fn attach(tx: &mut Tx, at: Option<String>) {
    let options = rune::FileDialogOptions { title: "Attach files".into(), ..Default::default() };
    tx.open_files(options, move |s: &mut App, picked, _| {
        if let Ok(Some(paths)) = picked && !paths.is_empty() {
            acting(s, at, |s| add_files(s, paths.into_iter().map(|path| path.display().to_string())));
        }
    });
}

/// A square ghost icon button (`Button size="icon-sm" variant="ghost"`): 28 points, 16 icon.
pub fn icon_button(t: &T, i: &'static rune::Icon, label: &str, active: bool, ink: Color) -> El {
    let mut b = el()
        .size(28.0, 28.0)
        .center()
        .radius(theme::layout::CONTROL_RADIUS)
        .hover(t.c.accent)
        .press(t.c.accent)
        .cursor(Cursor::Pointer)
        .label(label.to_string())
        .help(label.to_string())
        .child(icon(i, 16.0).color(ink));
    if active {
        b = b.fill(t.c.accent);
    }
    b
}

/// A composer footer control: icon plus label, 28 tall.
fn control(t: &T, i: &'static rune::Icon, label: &str, color: Color) -> El {
    row()
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(theme::layout::CONTROL_RADIUS)
        .hover(t.c.accent)
        .cursor(Cursor::Pointer)
        .child(icon(i, 16.0).color(color))
        .child(text(label.to_string()).font(theme::SM_MEDIUM).color(color))
}

fn srgb(hex: &str) -> Color {
    rune::color::hex(hex).unwrap_or(Color::WHITE)
}

/// A provider's mark (ProviderInstanceIcon): OpenAI and the ACP glyph in the foreground ink,
/// Claude in its orange, OpenCode two-toned; anything else a generic bot.
pub fn provider_icon(t: &T, driver: &str, size: f32) -> El {
    use provider_icons::*;
    let ink = if t.dark { Color::WHITE } else { Color::BLACK };
    match driver {
        // `openai` and `anthropic` are text generator brands.
        "codex" | "openai" => icon(&OPENAI, size).color(ink),
        "claudeAgent" | "anthropic" => icon(&CLAUDE, size).color(srgb("#d97757")),
        "acpRegistry" => icon(&ACP_REGISTRY, size).color(ink),
        "opencode" => {
            let (outer, inner) = if t.dark { ("#F1ECEC", "#4B4646") } else { ("#211E1E", "#CFCECD") };
            el().size(size, size)
                .child(icon(&OPENCODE_INNER, size).color(srgb(inner)).absolute(0.0, 0.0))
                .child(icon(&OPENCODE, size).color(srgb(outer)).absolute(0.0, 0.0))
        }
        _ => provider_mark(t, driver, size).unwrap_or_else(|| icon(&icons::BOT, size).color(t.c.muted_foreground)),
    }
}

/// A provider package's layered mark (cursor, grok, kiro, ...), if the driver has one.
pub fn provider_mark(t: &T, driver: &str, size: f32) -> Option<El> {
    let layers = provider_icons::layers(driver)?;
    Some(layers.iter().fold(el().size(size, size), |mark, &(glyph, light, dark)| {
        mark.child(icon(glyph, size).color(srgb(if t.dark { dark } else { light })).absolute(0.0, 0.0))
    }))
}

/// Gives the open route's composer the caret, or takes it away (the find bar holds it).
pub fn set_focus(s: &mut App, focused: bool) {
    draft_mut(s).edit.focused = focused;
    if let Some(q) = question::editor(s) {
        question::editor_edit(s, &q.key).focused = focused;
    }
}

/// removeComposerImage: an image the prompt shows as a chip asks first, then goes with every
/// chip; deleting a chip from the text leaves its image attached. A file goes at once with its
/// chips (removeComposerFileFromDraft); deleting its chip removes it too (`reconcile_files`).
fn remove_attachment(s: &mut App, key: &str, path: &str) {
    let Some(d) = s.ui.chat.composer.drafts.get_mut(key) else { return };
    let referenced = chips::record_for(&d.contexts, path).is_some_and(|r| data::s(r, "kind") == "image" && chips::shows(&d.edit, r));
    if !referenced {
        d.attachments.retain(|a| a != path);
        drop_attachment(d, path);
        return;
    }
    let message = format!(
        "Remove {} from the message?\nIt is referenced in your text; removing it also removes every reference.",
        attachments::file_name(path)
    );
    let (key, path) = (key.to_owned(), path.to_owned());
    crate::shell::confirm::request(s, message, true, move |s: &mut App| {
        if let Some(d) = s.ui.chat.composer.drafts.get_mut(&key) {
            d.attachments.retain(|a| *a != path);
            drop_attachment(d, &path);
        }
    });
}

/// An attachment leaving the draft takes its chips and record with it.
fn drop_attachment(d: &mut Draft, path: &str) {
    let Some(record) = chips::record_for(&d.contexts, path).cloned() else { return };
    chips::strip(&mut d.edit, &record);
    d.contexts.retain(|r| *r != record);
}

/// Adds a file to the open route's draft, as a picked element's crop rides beside its chip.
pub fn attach_path(s: &mut App, path: String) {
    draft_mut(s).attachments.push(path);
}

/// Files dropped anywhere on the chat join the route's draft (WorkspaceFileDropOverlay).
pub fn drop_files(s: &mut App, files: &[std::path::PathBuf]) {
    acting(s, None, |s| add_files(s, files.iter().map(|p| p.display().to_string())));
}

pub(crate) fn drop_file_mention(s: &mut App, link: &str, [x, y]: [f32; 2]) -> bool {
    acting(s, None, |s| {
        if !matches!(route(s), Route::Thread(_) | Route::Home { .. })
            || question_editor(s).is_some() || project_required(s)
        {
            return false;
        }
        let Some((key, [left, top, width, height])) = s.ui.chat.composer.mention_drop_rect.as_ref() else { return false };
        if key != &active_key(s) || x < *left || y < *top || x >= left + width || y >= top + height {
            return false;
        }
        append_with_chips(s, &format!("{link} "), &[], " ");
        true
    })
}

/// insertTextAtEnd: text typed or pasted while nothing had focus lands at the end of the
/// route's prompt, which takes the caret. False when the prompt cannot take it.
pub fn insert_at_end(s: &mut App, text: &str) -> bool {
    acting(s, None, |s| {
        if editing_run(s).is_some() || question_editor(s).is_some() || project_required(s) {
            return false;
        }
        let d = draft_mut(s);
        d.edit.set_caret(d.edit.text.len());
        d.edit.insert(text);
        d.edit.focused = true;
        menu::refresh(s);
        true
    })
}

/// usePasteToFocusComposer: a stray paste lands at the end of the prompt with its copied context,
/// or folded as `pasted-text.txt` when long, unless Mod+Shift+V (`as_text`) pasted it.
pub fn paste_at_end(s: &mut App, text: &str, html: Option<&str>, as_text: bool) -> bool {
    acting(s, None, |s| {
        if text.is_empty() || editing_run(s).is_some() || question_editor(s).is_some() || project_required(s) {
            return false;
        }
        let d = draft_mut(s);
        d.edit.set_caret(d.edit.text.len());
        let fragment = html.and_then(crate::chat::timeline::actions::decode_context_html);
        if !fragment.is_some_and(|f| paste_context(s, text, &f)) && !fold_paste(s, text, as_text) {
            draft_mut(s).edit.insert(text);
        }
        draft_mut(s).edit.focused = true;
        menu::refresh(s);
        true
    })
}

/// The draft's files as its optimistic message shows them while they upload.
fn pending_attachments(s: &App, contexts: &[Value]) -> Value {
    let Some(d) = draft(s) else { return json!([]) };
    let files = d.attachments.iter().filter(|p| chips::keeps_attachment(p, contexts)).map(|path| {
        let name = attachments::file_name(path);
        let size = std::fs::metadata(path).map_or(0, |m| m.len());
        json!({"id": format!("pending:{path}"), "name": name, "mimeType": attachments::mime_type(&name), "sizeBytes": size})
    });
    Value::Array(files.collect())
}

/// Puts `text` back into the open route's draft after what is already there.
/// Sent-form text appended to the draft after `gap` (a rewound prompt, a file's "Add to chat"):
/// file links become mentions and context links chips, with the `records` they were sent with.
pub fn append_with_chips(s: &mut App, text: &str, records: &[Value], gap: &str) {
    append_chips_to(draft_mut(s), text, records, gap);
}

/// The draft a menu edits: the focused one, else the one being typed, which an open text menu
/// (a modal off macOS) holds focus away from until it closes.
fn menu_draft(s: &App) -> Option<String> {
    if question_editor(s).is_some() {
        return None;
    }
    let drafts = &s.ui.chat.composer.drafts;
    drafts.iter().find(|(_, draft)| draft.edit.focused).map(|(key, _)| key.clone())
        .or_else(|| Some(active_key(s)).filter(|key| drafts.contains_key(key)))
}

pub(crate) fn menu_editor(s: &App) -> Option<&TextEdit> {
    menu_draft(s).and_then(|key| s.ui.chat.composer.drafts.get(&key)).map(|draft| &draft.edit)
}

pub(crate) fn menu_edit(s: &mut App, apply: impl FnOnce(&mut TextEdit)) {
    let Some(key) = menu_draft(s) else { return };
    let Some(draft) = s.ui.chat.composer.drafts.get_mut(&key) else { return };
    if draft.edit.is_secure() {
        return;
    }
    let previous = draft.edit.text.clone();
    apply(&mut draft.edit);
    if previous != draft.edit.text {
        let target = key;
        let main = draft_key(s, s.frame_route());
        acting(s, (target != main).then_some(target), |s| {
            typed(s);
            s.ui.chat.composer.menu_active = 0;
            s.ui.chat.composer.stash.open = false;
            menu::refresh(s);
        });
    }
}

/// Attachments queued in draft `key`.
pub fn draft_attachment_count(s: &App, key: &str) -> usize {
    s.ui.chat.composer.drafts.get(key).map_or(0, |d| d.attachments.len())
}

/// A rewound prompt, its chips and images back into draft `key`; the caret follows only on `focus`.
pub fn restore_rewound(s: &mut App, key: &str, text: &str, records: &[Value], sent: &[Value], files: Vec<String>, focus: bool) {
    let d = s.ui.chat.composer.drafts.entry(key.to_owned()).or_default();
    if !text.trim().is_empty() {
        append_chips_to(d, text.trim(), &chips::rebind(records, sent, &files), "\n\n");
    }
    d.attachments.extend(files);
    d.edit.focused = focus;
}

fn append_chips_to(d: &mut Draft, text: &str, records: &[Value], gap: &str) {
    d.edit.set_caret(d.edit.text.len());
    if !d.edit.text.trim().is_empty() && !d.edit.text.ends_with(gap) {
        d.edit.insert(gap);
    }
    insert_chips(d, text, |id| records.iter().find(|r| data::s(r, "contextId") == id).cloned());
    d.edit.focused = true;
}

/// Sent-form text in place of the selection: file links become mentions, quotes their chips,
/// and context links chips when `record` has their record (by context id), else their labels.
fn insert_chips(d: &mut Draft, text: &str, record: impl Fn(&str) -> Option<Value>) {
    let (shown_text, shown) = chips::editable(text);
    let mut at = 0;
    for c in &shown {
        d.edit.insert(&shown_text[at..c.range.start]);
        let label = &shown_text[c.range.clone()];
        match record(&c.id) {
            _ if c.kind == "mention" => d.edit.insert_pill(c.id.clone(), label),
            _ if c.kind == "citation" => d.edit.insert_pill(chips::citation_pill(&c.id), label),
            Some(record) => {
                d.edit.insert_pill(chips::pill_id(&record), &chips::sanitize_label(data::s(&record, "label"), data::s(&record, "kind")));
                if !d.contexts.contains(&record) {
                    d.contexts.push(record);
                }
            }
            None => d.edit.insert(label),
        }
        at = c.range.end;
    }
    d.edit.insert(&shown_text[at..]);
}

/// readPastedComposerContext with useComposerContextImport: pasted text whose HTML carries copied
/// context (a message's copy) brings its chips back with their records. Terminal excerpts, review
/// comments and picked elements that clash with a different record here take a fresh id; a
/// thread on a machine this one does not link is dropped. A copied image or file, and a picked
/// element's screenshot, download from this environment into the draft, their chips reading as
/// their names. False to paste the text as it is.
fn paste_context(s: &mut App, text: &str, fragment: &Value) -> bool {
    let (_, shown) = chips::editable(text);
    let own = s.state().config.as_ref().map(|c| data::s(&c["environment"], "environmentId").to_owned()).unwrap_or_default();
    let links = s.ui.settings.results.get("peerLinks.list").and_then(|r| r["links"].as_array());
    let reachable = |env: &str| env == own || links.is_some_and(|l| l.iter().any(|link| data::s(link, "environmentId") == env));
    let all = fragment["records"].as_array().map(Vec::as_slice).unwrap_or_default();
    let named = |r: &&Value| shown.iter().any(|c| c.id == data::s(r, "contextId"));
    let records: Vec<Value> = all
        .iter()
        .filter(named)
        .filter(|r| match data::s(r, "kind") {
            "terminal" | "review-comment" | "environment" | "element" | "preview-annotation" => true,
            "thread" => reachable(data::s(r, "environmentId")),
            _ => false,
        })
        .cloned()
        .collect();
    let files: Vec<Value> = all.iter().filter(named).filter(|r| matches!(data::s(r, "kind"), "image" | "file")).cloned().collect();
    if records.is_empty() && files.is_empty() {
        return false;
    }
    let key = active_key(s);
    let d = draft_mut(s);
    // An annotation's screenshot, by the image record's id, under the annotation's own id.
    let mut screenshots: Vec<(String, String)> = Vec::new();
    let imported: Vec<(String, Value)> = records
        .into_iter()
        .map(|mut r| {
            let (id, kind) = (data::s(&r, "contextId").to_owned(), data::s(&r, "kind").to_owned());
            let clash = d.contexts.iter().any(|c| data::s(c, "contextId") == id && data::s(c, "kind") == kind && *c != r);
            let same = d.contexts.contains(&r);
            if clash && matches!(kind.as_str(), "terminal" | "review-comment" | "element" | "preview-annotation") {
                let fresh = s5_net::uuid();
                r["contextId"] = json!(chips::context_id(&kind, &fresh));
                if kind == "preview-annotation" {
                    r["annotationId"] = json!(fresh);
                }
            }
            let screenshot = data::s(&r, "screenshotContextId");
            if kind == "preview-annotation" && !screenshot.is_empty() && !same {
                screenshots.push((screenshot.to_owned(), data::s(&r, "annotationId").to_owned()));
            }
            (id, r)
        })
        .collect();
    insert_chips(d, text, |id| imported.iter().find(|(from, _)| from == id).map(|(_, r)| r.clone()));
    d.edit.focused = true;
    let wanted: Vec<(Value, String)> = files
        .into_iter()
        .map(|r| {
            let name = data::s(&r, "name").to_owned();
            (r, name)
        })
        .chain(screenshots.into_iter().filter_map(|(image, annotation)| {
            let record = all.iter().find(|r| data::s(r, "contextId") == image)?;
            Some((record.clone(), format!("preview-annotation-{annotation}.png")))
        }))
        .collect();
    if wanted.is_empty() {
        return true;
    }
    let here = data::s(&fragment["source"], "environmentId") == own;
    for (record, file) in wanted {
        match s.src.net().filter(|_| here) {
            Some(net) => s.ui.chat.composer.imports.start(net, key.clone(), &record, file),
            None => {
                let title = format!("Couldn't bring {} into this message", data::s(&record, "name"));
                crate::shell::palette::toast_error_brief(s, &title, Some("The environment it came from is not connected. Attach the file again."));
            }
        }
    }
    true
}

pub fn append_to_draft(s: &mut App, text: &str) {
    let d = draft_mut(s);
    let next = if d.edit.text.trim().is_empty() { text.to_owned() } else { format!("{}\n\n{text}", d.edit.text.trim_end()) };
    d.edit.replace_text(&next);
    d.edit.set_caret(next.len());
}

pub(crate) fn set_text(s: &mut App, text: &str) {
    let d = draft_mut(s);
    d.edit.replace_text(text);
    d.edit.set_caret(text.len());
    d.edit.focused = true;
}

/// Changes the open thread's projection in the fixture.
fn patch_projection(s: &mut App, patch: impl FnOnce(&mut Value)) {
    let Route::Thread(id) = s.route.clone() else { return };
    if let data::Source::Fixture(state) = &mut s.src
        && let Some(v) = state.thread_views.get_mut(&id)
    {
        patch(&mut v.projection);
    }
}

/// Changes the fixture's server config.
fn patch_config(s: &mut App, patch: impl FnOnce(&mut Value)) {
    if let data::Source::Fixture(state) = &mut s.src
        && let Some(config) = state.config.as_mut()
    {
        patch(config);
    }
}

fn meter_on(s: &mut App) {
    s.client_settings.values.insert("contextWindowMeterEnabled".into(), json!(true));
}

/// The showcase thread's live turn reporting `used` of a 200k window.
fn context_scene(s: &mut App, used: f64) {
    on_replay_showcase(s);
    meter_on(s);
    let Route::Thread(id) = s.route.clone() else { return };
    if let data::Source::Fixture(state) = &mut s.src
        && let Some(v) = state.thread_views.get_mut(&id)
    {
        v.projection["providerTurns"] = json!([{"tokenUsage": {"usedTokens": used, "maxTokens": 200_000, "updatedAt": "2026-12-01T00:00:00.000Z"}}]);
    }
}

/// The showcase thread with three stashed prompts of different ages.
fn stash_scene(s: &mut App) {
    on_replay_showcase(s);
    let now = s.now_ms;
    s.ui.chat.composer.stash.entries = vec![
        json!({"id": "stash-1", "createdAt": now - 4 * 60_000, "draft": {"prompt": "Refactor the websocket retry loop to back off exponentially and log each attempt"}}),
        json!({"id": "stash-2", "createdAt": now - 3 * 3_600_000, "draft": {"prompt": "Check these traces", "attachments": ["/tmp/trace-1.json", "/tmp/trace-2.json"]}}),
        json!({"id": "stash-3", "createdAt": now - 2 * 86_400_000, "draft": {"prompt": "", "attachments": ["/tmp/screenshot.png"]}}),
    ];
}

fn on_replay_showcase(s: &mut App) {
    crate::scene_clock(s);
    if let Some(id) = s.state().threads.iter().find(|t| t["title"] == "Replay showcase").map(|t| data::s(t, "id").to_string()) {
        s.navigate(Route::Thread(id));
    }
}

/// The references were captured when `server` was the only project, so the draft opens there.
fn on_home(s: &mut App) {
    crate::scene_clock(s);
    let server = s.state().projects.iter().find(|p| p["title"] == "server").map(|p| data::s(p, "id").to_string());
    s.navigate(Route::Home { project_id: server });
}

/// Marks the open thread as running, as the server reports a run in flight.
fn seed_running(s: &mut App) {
    let id = draft_key(s, s.frame_route());
    if let crate::data::Source::Fixture(state) = &mut s.src
        && let Some(t) = state.threads.iter_mut().find(|t| data::s(t, "id") == id)
    {
        t["activeRunId"] = json!("run:scene");
        t["status"] = json!("running");
    }
}

/// The showcase on Claude with a 240k-token session last reported three hours ago.
fn cold_claude_scene(s: &mut App) {
    on_replay_showcase(s);
    s.now_ms = data::iso_ms("2026-12-01T03:00:00.000Z").unwrap_or(s.now_ms);
    draft_mut(s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
    patch_projection(s, |p| {
        p["providerTurns"] = json!([{"tokenUsage": {"usedTokens": 240_000, "maxTokens": 1_000_000, "updatedAt": "2026-12-01T00:00:00.000Z"}}]);
    });
}

/// Scenes for the composer, topbar, home and details card.
pub const SCENES: &[(&str, fn(&mut App))] = &[
    ("composer-auto-update-available", system_banners::scene_available),
    ("composer-auto-update-running", system_banners::scene_running),
    ("composer-auto-update-failed", system_banners::scene_failed),
    ("composer-auto-update-machines", system_banners::scene_machines),
    ("composer-notice-details", banners::scene_notice_details),
    ("composer-chip-unresolved", |s| {
        on_replay_showcase(s);
        let own = s.state().config.as_ref().map(|c| data::s(&c["environment"], "environmentId").to_owned()).unwrap_or_default();
        set_text(s, "Compare ");
        add_context(s, chips::thread("elsewhere", "t-9", "Reconnect fix on Build box"));
        add_context(s, chips::thread(&own, "t-gone", "Deleted spike"));
        let d = draft_mut(s);
        d.edit.insert_pill(format!("{}thread/lost", chips::PILL), "Lost context");
        d.edit.insert(" ");
    }),
    ("composer-question-files", |s| {
        let thread = s.state().thread_views.iter().find(|(_, v)| data::s(&v.projection["thread"], "title") == "Timeline question fixture").map(|(id, _)| id.clone());
        let Some(thread) = thread else { return };
        s.navigate(Route::Thread(thread));
        if let data::Source::Fixture(state) = &mut s.src {
            state.config.get_or_insert_with(|| json!({}));
        }
        let dir = std::env::temp_dir().join("s5-scene-attachments");
        let pdf = dir.join("schema-notes.pdf");
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(&pdf, vec![b'%'; 96 * 1024]);
        }
        let video = data::fixtures_dir().join("video/high-bframes.mp4");
        if let Some(key) = question::files_key(s) {
            s.ui.chat.composer.drafts.entry(key).or_default().attachments = vec![pdf.display().to_string(), video.display().to_string()];
        }
    }),
    ("composer-video-preview", |s| {
        on_replay_showcase(s);
        let video = data::fixtures_dir().join("video/high-bframes.mp4").display().to_string();
        draft_mut(s).attachments = vec![video.clone()];
        crate::chat::timeline::media::preview_local_video(s, &video);
    }),
    ("home-empty", on_home),
    ("home-typed", |s| {
        on_home(s);
        set_text(s, "Summarize the server's orchestration layer");
    }),
    ("composer-idle", on_replay_showcase),
    ("composer-typed", |s| {
        on_replay_showcase(s);
        set_text(s, "hi");
    }),
    ("composer-working", |s| {
        on_replay_showcase(s);
        seed_running(s);
    }),
    ("composer-model", |s| {
        on_replay_showcase(s);
        picker::toggle(s);
    }),
    ("composer-picker-chatgpt-sharing", picker::chatgpt_sharing_scene),
    ("composer-mention", |s| {
        on_replay_showcase(s);
        set_text(s, "@");
        menu::refresh(s);
    }),
    ("composer-slash", |s| {
        on_replay_showcase(s);
        set_text(s, "/");
        menu::refresh(s);
    }),
    ("composer-contexts", |s| {
        on_replay_showcase(s);
        set_text(s, "Why does ");
        for record in chips::samples() {
            add_context(s, record);
        }
    }),
    ("composer-chip-details", |s| {
        on_replay_showcase(s);
        set_text(s, "Why does ");
        for record in chips::samples() {
            add_context(s, record);
        }
        let d = draft_mut(s);
        let end = d.edit.pills().map(|(r, _)| r.end).next().unwrap_or(0);
        d.edit.set_caret(end);
    }),
    ("composer-pr", |s| {
        on_replay_showcase(s);
        set_text(s, "Review #");
        menu::refresh(s);
    }),
    ("composer-mention-threads", menu::threads_scene),
    ("composer-skill-pill", menu::skill_pill_scene),
    // The model picker opened from a side chat's composer opens over that composer.
    ("chat-side-pane-picker", |s| {
        if let Some((_, setup)) = crate::chat::timeline::SCENES.iter().find(|(name, _)| *name == "chat-side-pane") {
            setup(s);
        }
        acting(s, Some("scene-side".into()), picker::toggle);
    }),
    ("composer-effort", |s| {
        on_replay_showcase(s);
        let d = draft_mut(s);
        d.model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        d.effort = Some("high".into());
        picker::toggle(s);
    }),
    ("composer-effort-bars", |s| {
        on_replay_showcase(s);
        s.client_settings.values.insert("effortDisplay".into(), json!("bars"));
        let d = draft_mut(s);
        d.model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        d.effort = Some("medium".into());
    }),
    ("composer-prompt-font", |s| {
        on_replay_showcase(s);
        for (key, value) in [("typographyAdvanced", json!(true)), ("fontFamilyComposer", json!("monospace")), ("fontSizePrompt", json!(17))] {
            s.client_settings.values.insert(key.into(), value);
        }
        set_text(s, "Rename `fetchUser` to `loadUser` and update the call sites.");
    }),
    ("composer-context", |s| context_scene(s, 42_400.0)),
    ("composer-context-full", |s| context_scene(s, 186_000.0)),
    ("composer-context-popover", |s| {
        on_replay_showcase(s);
        meter_on(s);
        let Route::Thread(id) = s.route.clone() else { return };
        if let data::Source::Fixture(state) = &mut s.src
            && let Some(v) = state.thread_views.get_mut(&id)
        {
            v.projection["thread"]["activeProviderThreadId"] = json!("scene-provider-thread");
            v.projection["providerThreads"] = json!([{"id": "scene-provider-thread", "contextUsage": {
                "usedTokens": 128_400, "maxTokens": 200_000, "totalProcessedTokens": 1_240_000,
                "compactsAutomatically": true, "cost": {"amount": 1.284, "currency": "USD"}}}]);
        }
        s.ui.chat.composer.context.trigger = true;
    }),
    ("composer-attachments", |s| {
        on_replay_showcase(s);
        draft_mut(s).attachments = vec!["/home/ubuntu/s5code/README.md".into(), "/home/ubuntu/s5code/package.json".into()];
    }),
    ("composer-file-chip", |s| {
        on_replay_showcase(s);
        let dir = std::env::temp_dir().join("s5-scene-attachments");
        let pdf = dir.join("design-review.pdf");
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(&pdf, vec![b'%'; 240 * 1024]);
        }
        set_text(s, "Summarize the review notes");
        draft_mut(s).attachments = vec![pdf.display().to_string(), "/nonexistent/moved-away.csv".into()];
    }),
    ("composer-file-preview", |s| file_preview_scene(s, "migration-plan.md", "# Migration plan\n\nMove billing to the new schema in three steps:\n\n1. Add the `invoices_v2` table.\n2. Backfill from `invoices`, newest first.\n3. Switch reads, then drop the old table.\n\n| Step | Owner | Risk |\n| --- | --- | --- |\n| Add table | Ada | Low |\n| Backfill | Bob | Medium |\n")),
    ("composer-file-preview-large", |s| {
        let line = "2026-03-10T12:00:00Z INFO server: request handled in 4ms path=/api/threads status=200\n";
        file_preview_scene(s, "server.log", line.repeat(1024 * 1024 / line.len() + 2));
    }),
    ("composer-file-preview-pdf", |s| file_preview_scene(s, "build-report.pdf", crate::panel::file_viewers::fixture_pdf(0))),
    ("composer-file-preview-pdf-large", |s| file_preview_scene(s, "build-archive.pdf", crate::panel::file_viewers::fixture_pdf(3 * 1024 * 1024))),
    ("composer-skill-popover", |s| {
        menu::skill_pill_scene(s);
        let d = draft_mut(s);
        let end = d.edit.pills().map(|(r, _)| r.end).next().unwrap_or(0);
        d.edit.set_caret(end);
        d.edit.focused = true;
    }),
    ("composer-stash-badge", |s| {
        stash_scene(s);
        set_text(s, "Now look at the reconnect path");
    }),
    ("composer-stash-menu", |s| {
        stash_scene(s);
        s.ui.chat.composer.stash.open = true;
    }),
    ("composer-model-search", |s| {
        on_replay_showcase(s);
        picker::toggle(s);
        let query = &mut s.ui.chat.composer.picker.query;
        query.replace_text("5");
        query.set_caret(1);
    }),
    ("composer-permissions", |s| {
        on_replay_showcase(s);
        draft_mut(s).runtime_mode = Some("approval-required".into());
    }),
    ("composer-permissions-menu", |s| {
        on_replay_showcase(s);
        draft_mut(s).runtime_mode = Some("approval-required".into());
        s.ui.chat.composer.permissions_open = true;
    }),
    ("composer-dictation-recording", |s| {
        on_replay_showcase(s);
        dictation::scene(s);
    }),
    ("composer-mode-shortcut", |s| {
        on_replay_showcase(s);
        picker::open_permissions(s);
    }),
    ("composer-permissions-limited", |s| {
        on_replay_showcase(s);
        patch_config(s, |c| c["managedPolicy"] = json!({"organization": "Example Corp", "lockedSettings": [], "limits": {"maxRuntimeMode": "auto-accept-edits"}}));
        draft_mut(s).runtime_mode = Some("approval-required".into());
        s.ui.chat.composer.permissions_open = true;
    }),
    ("composer-resume", |s| {
        on_replay_showcase(s);
        patch_projection(s, |p| {
            if let Some(run) = p["runs"].as_array_mut().and_then(|runs| runs.last_mut()) {
                run["status"] = json!("interrupted");
            }
        });
    }),
    ("composer-steer", |s| {
        on_replay_showcase(s);
        seed_running(s);
        set_text(s, "Also cover the reconnect path");
    }),
    ("composer-queue", |s| {
        on_replay_showcase(s);
        seed_running(s);
        s.client_settings.values.insert("followUpBehavior".into(), json!("queue"));
        set_text(s, "Then update the docs");
    }),
    ("composer-prompt-too-long", |s| {
        on_replay_showcase(s);
        let line = format!("{}\n", "lorem ipsum ".repeat(9));
        set_text(s, &line.repeat(120_050 / line.len() + 1));
        s.ui.chat.composer.length_error = Some(active_key(s));
    }),
    ("composer-no-provider", |s| {
        on_replay_showcase(s);
        patch_config(s, |c| c["providers"] = json!([]));
    }),
    ("composer-locked-provider", |s| {
        on_replay_showcase(s);
        patch_projection(s, |p| {
            p["providerThreads"] = json!([]);
            p["providerSessions"] = json!([{"id": "scene-session", "status": "ready", "capabilities": {"sessions": {"supportsProviderSwitchingViaHandoff": false}}}]);
        });
        picker::toggle(s);
    }),
    ("composer-favorites", |s| {
        on_replay_showcase(s);
        s.client_settings.values.insert("favorites".into(), json!([{"provider": "opencode", "model": "opencode/big-pickle"}, {"provider": "claudeAgent", "model": "claude-opus-5-5"}]));
        picker::toggle(s);
        s.ui.chat.composer.picker.rail = Some("favorites".into());
        s.ui.chat.composer.picker.hovered = Some(0);
    }),
    ("composer-model-options", |s| {
        on_replay_showcase(s);
        draft_mut(s).model = Some(("opencode".into(), "opencode/beam-free".into()));
        picker::toggle(s);
    }),
    ("composer-fast", |s| {
        on_replay_showcase(s);
        draft_mut(s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        set_option(s, "fastMode", json!(true));
        set_text(s, "ultrathink about the retry loop");
        picker::toggle(s);
    }),
    ("composer-effort-thinking", |s| {
        on_replay_showcase(s);
        draft_mut(s).model = Some(("claudeAgent".into(), "claude-haiku-4-5".into()));
        picker::toggle(s);
    }),
    ("composer-effort-locked", |s| {
        on_replay_showcase(s);
        draft_mut(s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        set_text(s, "Please ultrathink about the retry loop");
        picker::toggle(s);
    }),
    ("composer-usage-limits", |s| {
        on_replay_showcase(s);
        patch_config(s, usage_limits::scene_limits);
        draft_mut(s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        set_text(s, "/usage-limits");
        send(s, false);
        // The windows were written for this instant.
        if let Some(open) = s.ui.chat.composer.usage.open.as_mut() {
            open.1 = data::iso_ms("2026-12-01T00:00:00.000Z").unwrap_or(open.1);
        }
    }),
    // The details card with "Usage limits" and "Context window" shown.
    ("chat-details-usage", |s| {
        on_replay_showcase(s);
        patch_config(s, usage_limits::scene_limits);
        draft_mut(s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        s.client_settings.values.insert("threadDetailsUsageEnabled".into(), serde_json::json!(true));
        s.now_ms = data::iso_ms("2026-12-01T00:00:00.000Z").unwrap_or(s.now_ms);
    }),
    // `/usage-limits` sent from a side chat's composer opens the panel on that composer.
    ("chat-side-composer-usage-limits", |s| {
        if let Some((_, setup)) = crate::chat::timeline::SCENES.iter().find(|(name, _)| *name == "chat-side-pane") {
            setup(s);
        }
        patch_config(s, usage_limits::scene_limits);
        acting(s, Some("scene-side".into()), |s| {
            draft_mut(s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
            set_text(s, "/usage-limits");
            send(s, false);
        });
        if let Some(open) = s.ui.chat.composer.usage.open.as_mut() {
            open.1 = data::iso_ms("2026-12-01T00:00:00.000Z").unwrap_or(open.1);
        }
    }),
    ("composer-draft-hero-centred", on_home),
    ("composer-attachments-reattach", |s| {
        stash_scene(s);
        stash::restore(s, 1);
    }),
    ("composer-compact-controls", |s| {
        on_replay_showcase(s);
        s.ui.shell.panel_open = true;
        let d = draft_mut(s);
        d.model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        d.runtime_mode = Some("approval-required".into());
        s.ui.chat.composer.more_open = true;
    }),
    // A connection without `orchestration:operate`: Send stays off and says why.
    ("composer-send-disabled-readonly", |s| {
        on_replay_showcase(s);
        let env = s.ui.env.active.clone();
        crate::settings::permissions::set_session(s, &env, json!({"authenticated": true, "permissions": ["orchestration:read"]}));
        set_text(s, "Ship the reconnect fix");
    }),
    ("composer-compact-and-send", |s| {
        cold_claude_scene(s);
        set_text(s, "Pick up where we left off");
    }),
    ("composer-compact-keep", |s| {
        cold_claude_scene(s);
        set_text(s, "Pick up where we left off");
        toggle_full_history(s);
    }),
    ("composer-image-thumbnails", |s| {
        on_replay_showcase(s);
        let dir = std::env::temp_dir().join("s5-scene-thumbnails");
        let _ = std::fs::create_dir_all(&dir);
        let shot = dir.join("screenshot.png");
        let gradient = image::RgbaImage::from_fn(640, 400, |x, y| image::Rgba([(x * 255 / 640) as u8, (y * 255 / 400) as u8, 180, 255]));
        let _ = image::DynamicImage::ImageRgba8(gradient).save(&shot);
        let shot = shot.display().to_string();
        set_text(s, "What's wrong with this layout?");
        draft_mut(s).attachments = vec![shot.clone(), "/home/ubuntu/s5code/README.md".into()];
        s.ui.chat.composer.thumbs.load_now(&shot);
    }),
    // A queued snapshot's wide tile with its app and window, the accessibility popover open.
    ("composer-snapshot", |s| {
        on_replay_showcase(s);
        let dir = std::env::temp_dir().join("s5-scene-snapshot");
        let _ = std::fs::create_dir_all(&dir);
        let shot = dir.join("snapshot.png");
        let _ = image::DynamicImage::ImageRgba8(crate::chat::snapshot::scene_picture()).save(&shot);
        let shot = shot.display().to_string();
        let source = crate::chat::snapshot::scene_source();
        let _ = std::fs::write(crate::desktop::capture::source_path(&shot), source.to_string());
        set_text(s, "Why does the download link look disabled?");
        draft_mut(s).attachments = vec![shot.clone()];
        s.ui.chat.composer.thumbs.load_now(&shot);
        s.ui.chat.snapshot.open = Some(("composer-snapshot-contents-0".into(), source));
    }),
    // Attaching a picture to typed text puts its chip at the caret.
    ("composer-image-chip", |s| {
        image_chip_scene(s);
    }),
    // A file joins as a chip at the caret, an image's beside it.
    ("composer-file-chip", file_chip_scene),
    // Removing a picture the text names asks first.
    ("composer-image-chip-remove", |s| {
        let shot = image_chip_scene(s);
        let key = active_key(s);
        remove_attachment(s, &key, &shot);
    }),
    ("composer-list-continuation", |s| {
        on_replay_showcase(s);
        set_text(s, "Plan:\n1. Reproduce the drop\n2. Add a retry");
        list_edit(s, lists::enter);
    }),
    // A new worktree still setting up: Send waits with "Preparing worktree".
    ("composer-send-preparing-worktree", |s| {
        on_replay_showcase(s);
        let Route::Thread(id) = s.route.clone() else { return };
        s.now_ms = data::iso_ms("2026-12-01T00:00:14.000Z").unwrap_or(s.now_ms);
        let at = |sec: u32| format!("2026-12-01T00:00:{sec:02}.000Z");
        let setup = json!({
            "threadId": id, "sequence": 3, "phase": "running", "startedAt": at(0),
            "stages": [
                {"id": "fetch", "status": "done", "startedAt": at(0), "endedAt": at(4)},
                {"id": "checkout", "status": "running", "percent": 62, "startedAt": at(4)},
                {"id": "setup-script", "status": "pending"},
                {"id": "agent", "status": "pending"},
            ],
        });
        crate::chat::timeline::worktree_setup::hold(s, &id, setup);
        set_text(s, "Add a retry to the reconnect loop");
    }),
    // A fenced block typed into the prompt, its language picker open.
    ("composer-code-block", |s| {
        on_replay_showcase(s);
        set_text(s, "Why does this panic?\n```rust");
        let d = draft_mut(s);
        code_block::open(&mut d.edit, &mut d.code_langs);
        d.edit.insert("fn main() {\n    let v: Vec<u8> = Vec::new();\n    v[0];\n}");
        s.ui.chat.composer.code_menu = true;
    }),
    // The language picker searched down to a few, then to none.
    ("composer-code-block-search", |s| {
        on_replay_showcase(s);
        set_text(s, "Why does this panic?\n```rust");
        let d = draft_mut(s);
        code_block::open(&mut d.edit, &mut d.code_langs);
        s.ui.chat.composer.code_menu = true;
        s.ui.chat.composer.code_query = TextEdit::new("py");
    }),
    ("topbar-rename", |s| {
        on_replay_showcase(s);
        crate::chat::topbar::start_rename(s);
    }),
    ("details-card", on_replay_showcase),
    ("details-hidden", |s| {
        on_replay_showcase(s);
        crate::chat::details::toggle(s, true);
    }),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The routed thread is read where it was last found while the live rows hold, and found
    /// again when they or the route change.
    #[test]
    fn the_routed_thread_and_project_follow_the_live_rows() {
        let mut s = App::new();
        let mut net = s5_net::Net::offline();
        *net.state_mut() = s.state().clone();
        s.src = data::Source::Live(net);
        let ids: Vec<String> = s.state().threads.iter().map(|t| data::s(t, "id").to_owned()).collect();
        let found = |s: &App| ctx(s).thread.map(|t| data::s(t, "id").to_owned());
        s.route = Route::Thread(ids[1].clone());
        assert_eq!(found(&s).as_ref(), Some(&ids[1]));
        assert_eq!(found(&s).as_ref(), Some(&ids[1]), "FAILED: asked again, the same row");
        {
            let st = s.src.net().expect("live").state_mut();
            st.threads.remove(0);
            st.shell_revision += 1;
        }
        assert_eq!(found(&s).as_ref(), Some(&ids[1]), "FAILED: a row that moved is found at its new place");
        s.route = Route::Thread(ids[2].clone());
        assert_eq!(found(&s).as_ref(), Some(&ids[2]), "FAILED: another route reads its own thread");
        let project = ctx(&s).thread.map(|t| data::s(t, "projectId").to_owned());
        assert_eq!(ctx(&s).project.map(|p| data::s(p, "id").to_owned()), project, "FAILED: the thread's own project");
        {
            let st = s.src.net().expect("live").state_mut();
            st.threads.retain(|t| data::s(t, "id") != ids[2]);
            st.shell_revision += 1;
        }
        assert_eq!(found(&s), None, "FAILED: a thread gone from the shell is gone");
    }

    #[test]
    fn a_menu_edits_the_typed_draft_while_its_modal_holds_focus() {
        let mut s = App::new();
        set_text(&mut s, "fix teh test");
        draft_mut(&mut s).edit.focused = false;
        assert_eq!(menu_editor(&s).map(|edit| edit.text.as_str()), Some("fix teh test"));
        menu_edit(&mut s, |field| {
            field.set_selection(4, 7);
            field.insert("the");
        });
        assert_eq!(draft(&s).map(|d| d.edit.text.as_str()), Some("fix the test"));
    }

    #[test]
    fn an_attached_thread_strands_only_on_an_unlinked_machine() {
        let thread = |env: &str| json!({"kind": "thread", "environmentId": env, "title": env});
        let linked = vec!["peer".to_string()];
        assert_eq!(stranded(vec![thread("here"), thread("peer")], "here", &linked), None);
        assert_eq!(stranded(vec![thread("here"), thread("box")], "here", &linked), Some(thread("box")));
    }

    #[test]
    fn stored_answer_files_go_back_to_their_questions_and_stay_out_of_drafts() {
        let owners = ["q2".to_string(), "q1".to_string(), "q2".to_string()];
        let records = vec![json!({"id": "img"}), json!({"id": "a"}), json!({"id": "b"})];
        assert_eq!(by_question(&owners, records), json!({"q1": [{"id": "a"}], "q2": [{"id": "img"}, {"id": "b"}]}));
        let mut drafts = HashMap::new();
        drafts.insert("question:r1/q1".to_string(), Draft { attachments: vec!["/tmp/a.txt".into()], ..Draft::default() });
        assert_eq!(stored(&drafts), json!({}));
    }

    #[test]
    fn an_open_questions_answer_takes_files_and_text_until_the_server_cant() {
        let mut s = App::new();
        let thread = s.state().thread_views.iter().find(|(_, v)| data::s(&v.projection["thread"], "title") == "Timeline question fixture").map(|(id, _)| id.clone()).unwrap();
        s.navigate(Route::Thread(thread));
        let set_config = |s: &mut App, config: Option<Value>| {
            if let data::Source::Fixture(state) = &mut s.src {
                state.config = config;
            }
        };
        set_config(&mut s, Some(json!({})));
        let file = |name: &str| {
            let path = std::env::temp_dir().join(name);
            std::fs::write(&path, "notes").unwrap();
            path.display().to_string()
        };
        let (first, second) = (file("s5-question-answer-1.txt"), file("s5-question-answer-2.txt"));
        add_files(&mut s, [first.clone()]);
        let key = question::files_key(&s).unwrap();
        assert_eq!(s.ui.chat.composer.drafts[&key].attachments, vec![first], "FAILED: the file goes with the answer");
        let answer = &s.ui.chat.composer.drafts[&key];
        assert_eq!((answer.edit.pills().count(), answer.contexts.len()), (0, 0), "FAILED: an answer's files ride beside it, never as chips");
        assert!(draft(&s).is_none_or(|d| d.attachments.is_empty()), "FAILED: not with the thread's draft");
        assert!(insert_answer_text(&mut s, "[docs](/docs)", "Unable to add folder"));
        assert_eq!(question::editor(&s).unwrap().edit.text, "[docs](/docs)");
        assert_eq!(attachment_block(&s), None);
        set_config(&mut s, None);
        assert_eq!(attachment_block(&s), Some("Update this server to send files with question answers"));
        add_files(&mut s, [second]);
        assert_eq!(s.ui.chat.composer.drafts[&key].attachments.len(), 1, "FAILED: an unknown server takes no more files");
    }

    #[test]
    fn removing_a_context_takes_its_pill_and_trailing_space() {
        let mut s = App::new();
        let record = chips::terminal("term-1", "Terminal 1", 1, 2, "ls");
        let id = data::s(&record, "contextId").to_owned();
        add_thread_context(&mut s, "t1", record);
        assert_eq!(thread_contexts(&s, "t1").len(), 1);
        remove_context(&mut s, "t1", &id);
        let d = &s.ui.chat.composer.drafts["t1"];
        assert_eq!(d.edit.text, "");
        assert!(d.contexts.is_empty());
    }

    #[test]
    fn a_picked_effort_rides_in_the_model_selection() {
        let mut s = App::new();
        s.navigate(Route::Home { project_id: None });
        draft_mut(&mut s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        assert_eq!(effort(&s).as_deref(), Some("medium"));
        let ids: Vec<String> = effort_options(&s).unwrap().1.iter().map(|o| data::s(o, "id").to_owned()).collect();
        assert!(!ids.contains(&"ultrathink".to_owned()) && ids.contains(&"max".to_owned()));
        assert_eq!(model_selection(&s).unwrap(), json!({"instanceId": "claudeAgent", "model": "claude-opus-5-5"}));
        draft_mut(&mut s).effort = Some("high".into());
        assert_eq!(effort(&s).as_deref(), Some("high"));
        assert_eq!(model_selection(&s).unwrap()["options"], json!([{"id": "effort", "value": "high"}]));
        set_option(&mut s, "fastMode", json!(true));
        set_option(&mut s, "notAnOption", json!(1));
        assert_eq!(model_selection(&s).unwrap()["options"], json!([{"id": "fastMode", "value": true}, {"id": "effort", "value": "high"}]));
        let ids = ["low", "medium", "high"].map(String::from);
        assert_eq!(stepped(&ids, Some("medium"), 1).as_deref(), Some("high"));
        assert_eq!(stepped(&ids, Some("high"), 1), None);
        assert_eq!(stepped(&ids, Some("low"), -1), None);
        assert_eq!(stepped(&ids, None, 1), None);
        assert!(mentions_ultrathink("Ultrathink: fix it") && mentions_ultrathink("please ultrathink."));
        assert!(!mentions_ultrathink("ultrathinking") && !mentions_ultrathink("no_ultrathink"));
    }

    #[test]
    fn a_pick_on_the_threads_own_instance_is_saved_to_the_thread() {
        let mut s = App::new();
        let thread = s.state().threads.iter().find(|t| data::s(&t["modelSelection"], "instanceId") != "").cloned().unwrap();
        let (id, current) = (data::s(&thread, "id").to_owned(), thread["modelSelection"].clone());
        s.navigate(Route::Thread(id.clone()));
        assert_eq!(thread_pick(&s), None, "nothing changed");
        let instance = data::s(&current, "instanceId").to_owned();
        draft_mut(&mut s).model = Some((instance.clone(), "another-model".into()));
        assert_eq!(thread_pick(&s), Some((id, json!({"instanceId": instance, "model": "another-model"}))));
        draft_mut(&mut s).model = Some(("another-instance".into(), "m".into()));
        assert_eq!(thread_pick(&s), None, "another instance waits for a sent message");
    }

    #[test]
    fn plan_mode_follows_the_labs_setting() {
        let mut s = App::new();
        s.navigate(Route::Home { project_id: None });
        let d = draft_mut(&mut s);
        d.model = Some(("codex".into(), "gpt-5.5".into()));
        d.interaction_mode = Some("plan".into());
        s.client_settings.values.insert("planModeEnabled".into(), json!(false));
        assert!(!supports_plan(&s));
        assert_eq!(interaction_mode(&s), "default", "FAILED: plan mode off sends Chat");
        s.client_settings.values.insert("planModeEnabled".into(), json!(true));
        assert!(supports_plan(&s));
        assert_eq!(interaction_mode(&s), "plan");
        let agent = json!({"type": "select", "id": "agent", "currentValue": "plan", "options": [{"id": "build", "isDefault": true}, {"id": "plan"}]});
        assert_eq!(
            without_plan_agent(vec![agent, json!({"type": "boolean", "id": "fastMode"})]),
            [json!({"type": "select", "id": "agent", "currentValue": "build", "options": [{"id": "build", "isDefault": true}]}), json!({"type": "boolean", "id": "fastMode"})]
        );
        assert!(without_plan_agent(vec![json!({"type": "select", "id": "agent", "options": [{"id": "plan"}]})]).is_empty());
    }

    #[test]
    fn runtime_modes_follow_the_provider_and_the_policy_ceiling() {
        let modes = |o: &[ModeOption]| o.iter().map(|o| o.mode).collect::<Vec<_>>();
        let all = mode_options(&[], &Value::Null);
        assert_eq!(modes(&all), ["approval-required", "auto-accept-edits", "auto", "full-access"]);
        assert!(all.iter().all(|o| o.disabled.is_none()));
        assert_eq!(modes(&mode_options(&["approval-required", "full-access"], &Value::Null)), ["approval-required", "full-access"]);
        let policy = json!({"organization": "Example Corp", "limits": {"maxRuntimeMode": "auto-accept-edits"}});
        let reason = "Example Corp limits threads to Auto-accept edits.";
        let limited = mode_options(&[], &policy);
        assert_eq!(limited.iter().map(|o| o.disabled.as_deref()).collect::<Vec<_>>(), [None, None, Some(reason), Some(reason)]);
    }

    #[test]
    fn an_interrupted_run_or_a_held_queue_can_resume() {
        let runs = |runs: Value| json!({"runs": runs});
        let done = json!({"id": "r1", "status": "completed", "startedAt": "2026-01-01T00:00:00.000Z", "completedAt": "2026-01-01T00:01:00.000Z", "ordinal": 1});
        let interrupted = json!({"id": "r2", "status": "interrupted", "startedAt": "2026-01-01T00:02:00.000Z", "completedAt": "2026-01-01T00:03:00.000Z", "ordinal": 2});
        let held = json!({"id": "r3", "status": "queued", "ordinal": 3, "queueHeld": true});
        let later = json!({"id": "r4", "status": "completed", "startedAt": "2026-01-01T00:04:00.000Z", "completedAt": "2026-01-01T00:05:00.000Z", "ordinal": 4});
        let p = runs(json!([done.clone(), interrupted.clone(), held]));
        assert_eq!(resumable_run(&p).as_deref(), Some("r2"));
        assert!(held_queue(&p));
        let p = runs(json!([done, interrupted, later]));
        assert_eq!(resumable_run(&p), None);
        assert!(!held_queue(&p));
    }

    #[test]
    fn long_prompts_and_standalone_mode_commands_are_caught_before_sending() {
        assert_eq!(prompt_length_message(&format!("  {}  ", "a".repeat(120_000))), None);
        assert_eq!(
            prompt_length_message(&"a".repeat(120_001)).as_deref(),
            Some("Prompt is 1 character over the 120,000-character limit. Shorten or split it before sending.")
        );
        assert_eq!(
            prompt_length_message(&"\u{1F600}".repeat(61_000)).as_deref(),
            Some("Prompt is 2,000 characters over the 120,000-character limit. Shorten or split it before sending.")
        );
        assert_eq!(standalone_mode(" /PLAN "), Some("plan"));
        assert_eq!(standalone_mode("/default"), Some("default"));
        assert_eq!(standalone_mode("/plan the migration"), None);
    }

    #[test]
    fn a_changed_queued_edit_moves_into_an_empty_thread_draft_when_left() {
        let mut s = App::new();
        let id = data::s(&s.state().threads[0], "id").to_string();
        s.navigate(Route::Thread(id.clone()));
        edit_queued(&mut s, &id, "run-1", "original");
        cancel_queued_edit(&mut s);
        assert!(s.ui.chat.composer.editing.is_none());
        assert!(s.ui.chat.composer.drafts.get(&id).is_none_or(|d| d.edit.text.is_empty()));
        edit_queued(&mut s, &id, "run-1", "original");
        set_text(&mut s, "rewritten");
        cancel_queued_edit(&mut s);
        assert_eq!(s.ui.chat.composer.drafts[&id].edit.text, "rewritten");
        edit_queued(&mut s, &id, "run-1", "original");
        set_text(&mut s, "again");
        cancel_queued_edit(&mut s);
        assert_eq!(s.ui.chat.composer.drafts[&id].edit.text, "rewritten");
        assert!(!s.ui.chat.composer.drafts.keys().any(|k| k.starts_with("queued-edit:")));

        // The run leaves the queue elsewhere: the edit ends and says what became of it.
        let set_status = |s: &mut App, status: &str| {
            if let crate::data::Source::Fixture(local) = crate::env::local_mut(s) {
                local.thread_views.entry(id.clone()).or_default().projection["runs"] = json!([{"id": "run-1", "status": status}]);
            }
        };
        edit_queued(&mut s, &id, "run-1", "original");
        set_text(&mut s, "late");
        set_status(&mut s, "queued");
        assert!(!watch_queued_edit(&mut s));
        set_status(&mut s, "running");
        assert!(watch_queued_edit(&mut s) && s.ui.chat.composer.editing.is_none());
        assert_eq!(crate::shell::palette::toast_title(&s), Some("Queued message is no longer queued"));
        assert!(crate::shell::palette::toast_description(&s).is_some_and(|d| d.ends_with("was discarded.")), "FAILED: the thread's own draft wins");
    }

    #[test]
    fn queued_attachment_removal_prunes_only_records_that_lost_their_file() {
        let p = queued_edit_payload("thread", "run", "prompt", &[json!({"id": "kept"})], vec![
            json!({"contextId": "one", "attachmentId": "removed"}),
            json!({"contextId": "two", "attachmentId": "kept"}),
            json!({"contextId": "three"}),
        ]);
        assert_eq!(p["attachments"], json!([{"id": "kept"}]));
        assert_eq!(p["context"]["records"], json!([{"contextId": "two", "attachmentId": "kept"}, {"contextId": "three"}]));
    }

    #[test]
    fn a_files_tree_drop_requires_the_current_composer_and_inserts_a_mention() {
        let mut s = App::new();
        on_replay_showcase(&mut s);
        let key = active_key(&s);
        set_text(&mut s, "Look at");
        s.ui.chat.composer.mention_drop_rect = Some(("older-draft".into(), [20.0, 30.0, 100.0, 100.0]));
        let link = "[app.ts](src/app.ts)";
        assert!(!drop_file_mention(&mut s, link, [30.0, 40.0]));
        s.ui.chat.composer.mention_drop_rect = Some((key, [20.0, 30.0, 100.0, 100.0]));
        assert!(!drop_file_mention(&mut s, link, [10.0, 40.0]));
        assert!(drop_file_mention(&mut s, link, [30.0, 40.0]));
        let d = draft(&s).unwrap();
        assert_eq!(d.edit.text, "Look at app.ts ");
        assert_eq!(d.edit.pills().next().unwrap().1, "src/app.ts");
    }

    #[test]
    fn a_queued_save_retains_rejected_text_and_ignores_an_older_success() {
        let mut s = App::new();
        let thread = data::s(&s.state().threads[0], "id").to_owned();
        s.navigate(Route::Thread(thread.clone()));
        edit_queued(&mut s, &thread, "run-1", "original");
        set_text(&mut s, "changed");
        let revision = s.ui.chat.composer.editing_revision;
        finish_queued_save(&mut s, revision, &thread, Err(json!({"message": "rejected"})));
        assert_eq!(editing_run(&s), Some("run-1"));
        assert_eq!(draft(&s).unwrap().edit.text, "changed");

        edit_queued(&mut s, &thread, "run-1", "new edit");
        finish_queued_save(&mut s, revision, &thread, Ok(Value::Null));
        assert_eq!(draft(&s).unwrap().edit.text, "new edit");
        let current = s.ui.chat.composer.editing_revision;
        finish_queued_save(&mut s, current, &thread, Ok(Value::Null));
        assert_eq!(editing_run(&s), None);
        assert!(!s.ui.chat.composer.drafts.keys().any(|key| key.starts_with("queued-edit:")));
    }

    #[test]
    fn a_side_chat_composer_writes_into_its_own_thread_and_keys_apart() {
        let mut s = App::new();
        let ids: Vec<String> = s.state().threads.iter().take(2).map(|t| data::s(t, "id").to_owned()).collect();
        let (main, side) = (ids[0].clone(), ids[1].clone());
        s.navigate(Route::Thread(main.clone()));
        acting(&mut s, Some(side.clone()), |s| set_text(s, "side words"));
        assert_eq!(s.ui.chat.composer.drafts[&side].edit.text, "side words");
        assert!(s.ui.chat.composer.drafts.get(&main).is_none_or(|d| d.edit.text.is_empty()), "the route's draft is untouched");
        assert_eq!(ctx(&s).thread.map(|t| data::s(t, "id")), Some(main.as_str()), "outside a side composer it is the route's");
        within(&s, Some(side.clone()), || {
            assert_eq!(ctx(&s).thread.map(|t| data::s(t, "id")), Some(side.as_str()));
            assert_eq!(draft(&s).map(|d| d.edit.text.as_str()), Some("side words"));
            assert_eq!(keyed(&s, "composer-lane"), SIDE_LANE);
        });
        assert_eq!(keyed(&s, "composer-lane"), "composer-lane");

        // A queued edit belongs to the composer of the thread it was started on.
        s.ui.chat.composer.editing = Some((side.clone(), "run-1".into()));
        assert_eq!(editing_run(&s), None);
        within(&s, Some(side.clone()), || assert_eq!(editing_run(&s), Some("run-1")));
        s.ui.chat.composer.editing = None;

        // Overlays follow the composer used last, while its side chat is open beside the route.
        assert_eq!(s.ui.chat.composer.owner.as_deref(), Some(side.as_str()));
        assert_eq!(side_owner(&s), None);
        crate::panel::open_side_chat(&mut s, &main, &side);
        assert_eq!(side_owner(&s), Some(side.as_str()));
        acting(&mut s, None, |_| ());
        assert_eq!(side_owner(&s), None, "using the chat's composer takes them back");
    }

    #[test]
    fn a_rewound_prompt_returns_with_its_chips() {
        let mut s = App::new();
        s.navigate(Route::Home { project_id: None });
        set_text(&mut s, "draft");
        let pr = chips::samples().into_iter().find(|r| data::s(r, "kind") == "review-comment").unwrap();
        let sent = format!("open [a.rs](src/a.rs) and [{}](t3-context://v1/review-comment/{})", data::s(&pr, "label"), data::s(&pr, "contextId"));
        append_with_chips(&mut s, &sent, std::slice::from_ref(&pr), "\n\n");
        let d = draft(&s).unwrap();
        assert_eq!(d.edit.pills().count(), 2);
        let (text, contexts) = chips::outgoing(&d.edit, &d.contexts);
        assert_eq!(text, format!("draft\n\n{sent}"));
        assert_eq!(contexts.len(), 1);
    }

    #[test]
    fn thread_chips_say_when_this_machine_cant_read_them_or_they_are_gone() {
        let mut s = App::new();
        on_replay_showcase(&mut s);
        let own = s.state().config.as_ref().map(|c| data::s(&c["environment"], "environmentId").to_owned()).unwrap_or_default();
        let live = data::s(&s.state().threads[0], "id").to_owned();
        let records = [chips::thread("elsewhere", "t-9", "Far"), chips::thread(&own, "t-gone", "Gone"), chips::thread(&own, &live, "Live")];
        let notes = thread_notes(&s, &records);
        let expected = vec![(chips::pill_id(&records[0]), chips::UNREADABLE_THREAD, true), (chips::pill_id(&records[1]), chips::MISSING_THREAD, false)];
        assert_eq!(notes, expected);
    }

    #[test]
    fn a_copied_message_pastes_back_as_chips_at_the_caret() {
        use crate::chat::timeline::actions::{context_fragment, context_html, decode_context_html};
        let mut s = App::new();
        on_replay_showcase(&mut s);
        let own = s.state().config.as_ref().map(|c| data::s(&c["environment"], "environmentId").to_owned()).unwrap_or_default();
        let terminal = chips::terminal("main", "Main", 1, 2, "cargo test");
        let far = chips::thread("elsewhere", "t-9", "Far thread");
        let near = chips::thread(&own, "t-8", "Near thread");
        let machine = chips::environment("box", "Build box");
        let link = |r: &Value| format!("[{}](t3-context://v1/{}/{})", data::s(r, "label"), data::s(r, "kind"), data::s(r, "contextId"));
        let copied = format!("See {} from {} and {} on {}", link(&terminal), link(&far), link(&near), link(&machine));
        let records = [terminal.clone(), far.clone(), near.clone(), machine.clone()];
        let html = context_html(&copied, &context_fragment("env-1", Some("t-1"), Some("m-1"), &records).unwrap());
        let fragment = decode_context_html(&html).unwrap();
        set_text(&mut s, "before  after");
        draft_mut(&mut s).edit.set_caret(7);
        assert!(paste_context(&mut s, &copied, &fragment), "FAILED: the paste carries context");
        let d = draft(&s).unwrap();
        assert_eq!(d.edit.pills().count(), 3, "FAILED: a thread on an unlinked machine stays its label");
        assert_eq!(d.contexts, vec![terminal.clone(), near.clone(), machine.clone()]);
        let (text, sent) = outgoing(d);
        assert_eq!(text, format!("before See {} from Far thread and {} on {} after", link(&terminal), link(&near), link(&machine)));
        assert_eq!(sent.len(), 3);

        // The same copy again reuses its records; a clashing excerpt takes a fresh id.
        set_text(&mut s, "");
        draft_mut(&mut s).contexts.clear();
        assert!(paste_context(&mut s, &copied, &fragment));
        assert!(paste_context(&mut s, &copied, &fragment));
        assert_eq!(draft(&s).unwrap().contexts.len(), 3, "FAILED: an identical paste adds no records");
        draft_mut(&mut s).contexts[0]["text"] = json!("edited");
        assert!(paste_context(&mut s, &copied, &fragment));
        let d = draft(&s).unwrap();
        let ids: Vec<&str> = d.contexts.iter().filter(|r| data::s(r, "kind") == "terminal").map(|r| data::s(r, "contextId")).collect();
        assert!(ids.len() == 2 && ids[0] != ids[1], "FAILED: a clashing terminal excerpt is re-minted");
        assert!(!paste_context(&mut s, "no links", &fragment), "FAILED: records the text does not name are not pasted");

        // A picked element comes back as its chip; an image, which must download, as its name.
        let element = json!({"version": 1, "kind": "element", "contextId": "element_e1", "label": "button.primary", "selector": "button.primary"});
        let image = json!({"kind": "image", "contextId": "image_i1", "attachmentId": "att-1", "name": "shot.png", "label": "shot.png", "mimeType": "image/png", "sizeBytes": 10});
        let copied = format!("Fix {} as in {}", link(&element), format!("!{}", link(&image)));
        let html = context_html(&copied, &context_fragment(&own, Some("t-1"), None, &[element.clone(), image]).unwrap());
        set_text(&mut s, "");
        draft_mut(&mut s).contexts.clear();
        assert!(paste_context(&mut s, &copied, &decode_context_html(&html).unwrap()), "FAILED: an element and an image paste as context");
        let d = draft(&s).unwrap();
        assert_eq!(d.contexts, vec![element]);
        assert_eq!(outgoing(d).0, format!("Fix {} as in shot.png", link(&d.contexts[0])));
    }

    #[test]
    fn images_chip_into_a_prompt_with_text_bind_at_send_and_ask_before_taking_their_chips() {
        let mut s = App::new();
        on_replay_showcase(&mut s);
        let dir = std::env::temp_dir().join(format!("s5-image-chips-{}", s5_net::uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = |name: &str| {
            let path = dir.join(name);
            image::DynamicImage::ImageRgba8(image::RgbaImage::new(4, 4)).save(&path).unwrap();
            path.display().to_string()
        };
        let (first, second) = (png("first.png"), png("second.png"));
        add_files(&mut s, [first.clone()]);
        let d = draft(&s).unwrap();
        assert_eq!((d.edit.pills().count(), d.contexts.len()), (0, 0), "FAILED: into an empty prompt only the tile goes");

        set_text(&mut s, "Compare");
        add_files(&mut s, [second.clone()]);
        let d = draft(&s).unwrap();
        let chip = chips::record_for(&d.contexts, &second).cloned().expect("FAILED: a prompt with text takes the chip");
        let (text, records) = outgoing(d);
        assert_eq!(text, format!("Compare ![second.png](t3-context://v1/image/{}) ", data::s(&chip, "contextId")));
        assert_eq!(records.len(), 2, "FAILED: every image sends a record, chip or not");
        assert_eq!((data::s(&records[0], chips::LOCAL_PATH), &records[1]), (first.as_str(), &chip));

        // Only the second image was stored: the first's record goes, the second's binds.
        let mut payload = json!({"type": "message.dispatch", "context": {"version": 1, "records": records}});
        let stored = json!([{"type": "image", "id": "att-2", "name": "second.png", "mimeType": "image/png", "sizeBytes": 70}]);
        bind(&mut payload, std::slice::from_ref(&second), &stored);
        let bound = json!([{
            "version": 1, "kind": "image", "contextId": data::s(&chip, "contextId"), "label": "second.png",
            "attachmentId": "att-2", "name": "second.png", "mimeType": "image/png", "sizeBytes": 70,
        }]);
        assert_eq!(payload["context"]["records"], bound);

        let key = active_key(&s);
        remove_attachment(&mut s, &key, &first);
        assert_eq!(crate::shell::confirm::current(&s), None, "FAILED: an image the text does not name goes at once");
        assert_eq!(draft(&s).unwrap().attachments, vec![second.clone()]);
        chips::insert_attachments(&mut draft_mut(&mut s).edit, std::slice::from_ref(&chip));
        remove_attachment(&mut s, &key, &second);
        let ask = "Remove second.png from the message?\nIt is referenced in your text; removing it also removes every reference.";
        assert_eq!(crate::shell::confirm::current(&s), Some(ask));
        crate::shell::confirm::respond(&mut s, false);
        assert_eq!(draft(&s).unwrap().attachments.len(), 1, "FAILED: a cancel keeps the image and its chips");
        remove_attachment(&mut s, &key, &second);
        crate::shell::confirm::respond(&mut s, true);
        let d = draft(&s).unwrap();
        assert!(d.attachments.is_empty() && d.contexts.is_empty());
        assert_eq!((d.edit.pills().count(), d.edit.text.trim()), (0, "Compare"), "FAILED: every chip goes with it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_chip_at_the_caret_bind_at_send_and_go_with_their_chips() {
        let mut s = App::new();
        on_replay_showcase(&mut s);
        let dir = std::env::temp_dir().join(format!("s5-file-chips-{}", s5_net::uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, "notes").unwrap();
            path.display().to_string()
        };
        let (notes, log) = (write("notes.txt"), write("trace.log"));
        add_files(&mut s, [notes.clone()]);
        let d = draft(&s).unwrap();
        let chip = chips::record_for(&d.contexts, &notes).cloned().expect("FAILED: a file chips even into an empty prompt");
        assert_eq!((data::s(&chip, "kind"), data::s(&chip, "label")), ("file", "notes.txt"));
        let (text, records) = outgoing(d);
        assert_eq!(text, format!("[notes.txt](t3-context://v1/file/{}) ", data::s(&chip, "contextId")));
        assert_eq!(records, vec![chip.clone()]);

        let mut payload = json!({"type": "thread.create", "initialMessage": {"context": {"version": 1, "records": records}}});
        let stored = json!([{"type": "file", "id": "att-1", "name": "notes.txt", "mimeType": "text/plain", "sizeBytes": 5}]);
        bind(&mut payload, std::slice::from_ref(&notes), &stored);
        let bound = json!([{
            "version": 1, "kind": "file", "contextId": data::s(&chip, "contextId"), "label": "notes.txt",
            "attachmentId": "att-1", "name": "notes.txt", "mimeType": "text/plain", "sizeBytes": 5,
        }]);
        assert_eq!(payload["initialMessage"]["context"]["records"], bound, "FAILED: the file's record takes its stored id");

        // Removing a file asks nothing (removeComposerFileFromDraft) and takes every chip.
        add_files(&mut s, [log.clone()]);
        let key = active_key(&s);
        remove_attachment(&mut s, &key, &notes);
        assert_eq!(crate::shell::confirm::current(&s), None, "FAILED: a referenced file goes without asking");
        let d = draft(&s).unwrap();
        assert_eq!(d.attachments, vec![log.clone()]);
        assert!(chips::record_for(&d.contexts, &notes).is_none() && !chips::shows(&d.edit, &chip), "FAILED: its chips and record go with it");

        // Deleting a file's chip takes the file; adding it again brings a fresh chip.
        let log_chip = chips::record_for(&d.contexts, &log).cloned().unwrap();
        let d = draft_mut(&mut s);
        chips::strip(&mut d.edit, &log_chip);
        chips::reconcile_files(&d.edit, &d.contexts, &mut d.attachments);
        assert!(d.attachments.is_empty(), "FAILED: the file goes with its chip");
        add_files(&mut s, [log.clone()]);
        let d = draft(&s).unwrap();
        let again = chips::record_for(&d.contexts, &log).cloned().unwrap();
        assert!(chips::shows(&d.edit, &again) && again != log_chip, "FAILED: a file added back chips again");
        assert_eq!((d.attachments.len(), d.contexts.len()), (1, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_code_block_draft_sends_fenced_and_survives_a_restore() {
        let mut s = App::new();
        on_replay_showcase(&mut s);
        set_text(&mut s, "Fix this:\n```ts");
        let enter = KeyEvent::from(Key::Enter);
        assert_eq!(code_key(&mut s, &enter), Some(true), "FAILED: Enter on a fence opens a block");
        draft_mut(&mut s).edit.insert("const x = 1;");
        assert_eq!(code_key(&mut s, &enter), Some(false), "FAILED: Enter inside a block is the editor's");
        assert_eq!(outgoing(draft(&s).unwrap()).0, "Fix this:\n```ts\nconst x = 1;\n```");
        let back = restored(&json!({"d": stored_draft(draft(&s).unwrap())})).remove("d").unwrap();
        assert_eq!(outgoing(&back).0, "Fix this:\n```ts\nconst x = 1;\n```", "FAILED: a stored draft keeps its block");
        s.client_settings.values.insert("composerRichTextEnabled".into(), json!(false));
        set_text(&mut s, "```ts");
        assert_eq!(code_key(&mut s, &enter), None, "FAILED: a plain composer leaves fences as text");
        s.client_settings.values.insert("composerRichTextEnabled".into(), json!(true));
        set_text(&mut s, "```ts");
        assert_eq!(code_key(&mut s, &enter), Some(true));
        s.client_settings.values.insert("composerRichTextEnabled".into(), json!(false));
        assert_eq!(code_key(&mut s, &KeyEvent::from(Key::Tab)), None, "FAILED: a plain composer has no block keys");
    }

    #[test]
    fn effort_levels_map_to_bars_like_the_web_glyph() {
        let levels = |ids: &[&str]| ids.iter().map(|id| json!({"id": id, "label": id})).collect::<Vec<_>>();
        let codex = levels(&["low", "medium", "high", "xhigh"]);
        assert_eq!(effort_bars(&codex, "high"), Some((4, 3)));
        let claude = levels(&["low", "medium", "high", "max", "ultracode"]);
        assert_eq!(effort_bars(&claude, "low"), Some((3, 1)));
        assert_eq!(effort_bars(&claude, "max"), None);
        let off = levels(&["none", "low", "high"]);
        assert_eq!(effort_bars(&off, "none"), Some((2, 0)));
        assert_eq!(effort_bars(&off, "high"), Some((2, 2)));
        assert_eq!(effort_bars(&levels(&["on"]), "on"), None);
    }

    #[test]
    fn navigating_focuses_the_route_draft() {
        let mut s = App::new();
        let id = data::s(&s.state().threads[0], "id").to_string();
        s.navigate(Route::Thread(id.clone()));
        assert!(s.ui.chat.composer.drafts[&id].edit.focused);
        s.navigate(Route::Home { project_id: None });
        let key = draft_key(&s, &Route::Home { project_id: None });
        assert!(key.starts_with("home:") && s.ui.chat.composer.drafts[&key].edit.focused);
    }

    #[test]
    fn each_project_keeps_its_own_new_thread_draft() {
        let mut s = App::new();
        let projects = s.state().projects.iter().map(|p| data::s(p, "id").to_owned()).take(2).collect::<Vec<_>>();
        let [a, b] = &projects[..] else { panic!("two sample projects") };
        s.navigate(Route::Home { project_id: Some(a.clone()) });
        set_text(&mut s, "for a");
        s.navigate(Route::Home { project_id: Some(b.clone()) });
        assert!(draft(&s).is_none_or(|d| d.edit.text.is_empty()));
        set_text(&mut s, "for b");
        s.navigate(Route::Home { project_id: Some(a.clone()) });
        assert_eq!(draft(&s).unwrap().edit.text, "for a");

        let legacy = || HashMap::from([("home".to_owned(), Draft { edit: TextEdit::new("old"), ..Draft::default() })]);
        let key = home_key(a);
        assert_eq!(migrated(legacy(), Some(key.as_str()))[&key].edit.text, "old");
        assert!(migrated(legacy(), None).is_empty());
    }

    #[test]
    fn sending_resets_the_home_draft_but_keeps_thread_overrides() {
        let mut s = App::new();
        s.navigate(Route::Home { project_id: None });
        let d = draft_mut(&mut s);
        d.edit = TextEdit::new("hi");
        d.model = Some(("replay".into(), "write-approval".into()));
        d.runtime_mode = Some("approval-required".into());
        sent(&mut s);
        let d = draft(&s).unwrap();
        assert!(d.edit.text.is_empty() && d.model.is_none() && d.runtime_mode.is_none());

        let id = data::s(&s.state().threads[0], "id").to_string();
        s.navigate(Route::Thread(id));
        let d = draft_mut(&mut s);
        d.edit = TextEdit::new("hi");
        d.runtime_mode = Some("approval-required".into());
        sent(&mut s);
        let d = draft(&s).unwrap();
        assert!(d.edit.text.is_empty());
        assert_eq!(d.runtime_mode.as_deref(), Some("approval-required"));
    }

    #[test]
    fn drafts_round_trip_through_storage_with_their_chips() {
        let record = chips::terminal("t", "Terminal 1", 2, 2, "ls");
        let mut d = Draft::default();
        d.edit.insert("see ");
        d.edit.insert_pill(chips::pill_id(&record), "Terminal 1 line 2");
        d.edit.insert(" and @a");
        d.contexts = vec![record.clone(), chips::terminal("t", "Terminal 1", 5, 5, "deleted chip")];
        d.runtime_mode = Some("approval-required".into());
        d.options = vec![json!({"id": "fastMode", "value": true})];
        let mut drafts = HashMap::new();
        drafts.insert("thread-1".to_owned(), d);
        drafts.insert("home".to_owned(), Draft::default());
        drafts.insert("queued-edit:thread-1:run".to_owned(), Draft { edit: TextEdit::new("edit"), ..Draft::default() });
        let back = restored(&stored(&drafts));
        assert_eq!(back.keys().collect::<Vec<_>>(), [&"thread-1".to_owned()]);
        let d = &back["thread-1"];
        assert_eq!(d.edit.text, "see Terminal 1 line 2 and @a");
        assert_eq!(d.edit.pills().map(|(r, id)| (r, id.to_owned())).collect::<Vec<_>>(), [(4..21, chips::pill_id(&record))]);
        assert_eq!(d.contexts, [record]);
        assert_eq!(d.runtime_mode.as_deref(), Some("approval-required"));
        assert_eq!(d.options, [json!({"id": "fastMode", "value": true})]);
    }

    #[test]
    fn a_thinking_switch_fills_the_effort_column_and_ultrathink_locks_the_levels() {
        let mut s = App::new();
        s.navigate(Route::Home { project_id: None });
        draft_mut(&mut s).model = Some(("claudeAgent".into(), "claude-haiku-4-5".into()));
        assert!(effort_descriptor(&s).is_none());
        assert_eq!(reasoning_control(&s).map(|d| data::s(&d, "id").to_owned()).as_deref(), Some("thinking"));
        assert!(column_options(&s).is_empty(), "the switch is the column's effort, not an option below it");

        draft_mut(&mut s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        assert_eq!(reasoning_control(&s).map(|d| data::s(&d, "id").to_owned()).as_deref(), Some("effort"));
        set_text(&mut s, "Ultrathink:\nfix the loop");
        assert!(!effort_locked(&s), "a bare prefix leaves the levels alone");
        set_text(&mut s, "please ultrathink about it");
        assert!(effort_locked(&s));
        draft_mut(&mut s).effort = Some("low".into());
        step_effort(&mut s, 1);
        assert_eq!(draft(&s).unwrap().effort.as_deref(), Some("low"), "locked levels do not step");
        assert!(ultrathink_in_body("Ultrathink: then ultrathink"));
    }

    #[test]
    fn usage_limits_command_opens_the_panel_instead_of_sending() {
        let mut s = App::new();
        let id = data::s(&s.state().threads[0], "id").to_string();
        s.navigate(Route::Thread(id));
        draft_mut(&mut s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        set_text(&mut s, "/usage-limits");
        assert!(!usage_limits::takes_prompt(&s), "no limits reported yet");
        patch_config(&mut s, usage_limits::scene_limits);
        draft_mut(&mut s).attachments.push("/tmp/a.txt".into());
        assert!(!usage_limits::takes_prompt(&s), "anything besides the command sends as usual");
        draft_mut(&mut s).attachments.clear();
        send(&mut s, false);
        assert!(draft(&s).unwrap().edit.text.is_empty());
        assert!(s.ui.chat.composer.usage.open.is_some());
        // From a side chat's composer the panel opens under that composer's key, not the chat's.
        let side = data::s(&s.state().threads[1], "id").to_string();
        acting(&mut s, Some(side.clone()), |s| {
            draft_mut(s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
            set_text(s, "/usage-limits");
            send(s, false);
        });
        assert!(s.ui.chat.composer.usage.open.as_ref().is_some_and(|(key, _)| key.starts_with(&format!("{side}:"))));
    }

    #[test]
    fn send_waits_on_files_gone_from_disk() {
        let mut s = App::new();
        let id = data::s(&s.state().threads[0], "id").to_string();
        s.navigate(Route::Thread(id.clone()));
        set_text(&mut s, "see attached");
        draft_mut(&mut s).attachments.push("/nonexistent/s5/trace.json".into());
        assert_eq!(attachment_block(&s), Some("Attach the interrupted file again or remove it"));
        send(&mut s, false);
        assert_eq!(draft(&s).unwrap().edit.text, "see attached", "nothing was sent");
    }

    #[test]
    fn a_send_while_disconnected_says_it_was_not_sent() {
        let mut s = App::new();
        let id = data::s(&s.state().threads[0], "id").to_string();
        s.navigate(Route::Thread(id));
        set_text(&mut s, "hello");
        if let data::Source::Fixture(state) = &mut s.src {
            state.conn = s5_net::Conn::Closed(String::new());
        }
        send(&mut s, false);
        assert_eq!(crate::shell::palette::toast_title(&s), Some("Not connected: message not sent"));
        assert_eq!(draft(&s).unwrap().edit.text, "hello", "the draft stays");
    }

    #[test]
    fn the_draft_hero_centres_the_card_and_narrow_footers_fold_their_mode_block() {
        assert_eq!(hero_bottom(800.0, 120.0), 350.0);
        assert_eq!(hero_bottom(100.0, 120.0), BOTTOM);
        assert!(!folds_mode_block(720.0, 260.0, 0.0), "nothing to fold");
        assert!(!folds_mode_block(720.0, 260.0, 200.0));
        assert!(folds_mode_block(480.0, 260.0, 200.0));
    }

    #[test]
    fn send_chords_resolve_by_route_run_and_focus_like_the_web() {
        let mut s = App::new();
        let id = |n: &str| json!({"type": "identifier", "name": n});
        let and = |l: Value, r: Value| json!({"type": "and", "left": l, "right": r});
        let enter = |alt: bool| json!({"key": "enter", "modKey": true, "altKey": alt});
        if let data::Source::Fixture(state) = &mut s.src {
            state.config.get_or_insert_with(|| json!({}))["keybindings"] = json!([
                {"command": "composer.sendAlternate", "shortcut": enter(false), "whenAst": and(id("composerFocus"), id("turnRunning"))},
                {"command": "composer.sendBackground", "shortcut": enter(false), "whenAst": and(id("composerFocus"), id("draftThreadRoute"))},
                {"command": "composer.sendBackground", "shortcut": enter(true), "whenAst": and(id("composerFocus"), id("draftThreadRoute"))},
                {"command": "composer.sendAndNewThread", "shortcut": enter(true), "whenAst": and(id("composerFocus"), json!({"type": "not", "node": id("draftThreadRoute")}))},
            ]);
        }
        let resolved = |s: &App, alt: bool| {
            let mut e = KeyEvent::from(Key::Enter);
            e.mods.cmd = true;
            e.mods.ctrl = !cfg!(target_os = "macos");
            e.mods.alt = alt;
            SEND_COMMANDS.into_iter().find(|c| crate::panel::shortcut(s, &e, c))
        };
        let project = s.state().projects.iter().map(|p| data::s(p, "id").to_owned()).next().unwrap();
        s.navigate(Route::Home { project_id: Some(project) });
        draft_mut(&mut s).edit.focused = true;
        assert_eq!(resolved(&s, false), Some("composer.sendBackground"), "FAILED: Mod+Enter on a draft starts it in the background");
        assert_eq!(resolved(&s, true), Some("composer.sendBackground"));
        on_replay_showcase(&mut s);
        draft_mut(&mut s).edit.focused = true;
        assert_eq!(resolved(&s, false), None, "FAILED: an idle thread sends Mod+Enter in the foreground");
        assert_eq!(resolved(&s, true), Some("composer.sendAndNewThread"));
        seed_running(&mut s);
        assert_eq!(resolved(&s, false), Some("composer.sendAlternate"), "FAILED: a running turn flips steer and queue");
        draft_mut(&mut s).edit.focused = false;
        assert_eq!(resolved(&s, false), None, "FAILED: the prompt must have the keys");

        s.navigate(Route::Home { project_id: Some(s.state().projects[0]["id"].as_str().unwrap().to_owned()) });
        set_text(&mut s, "/model");
        draft_mut(&mut s).edit.focused = true;
        let menu = menu::open_menu(&s).expect("slash suggestion");
        assert!(!menu::items(&s, &menu).is_empty());
        let mut e = KeyEvent::from(Key::Enter);
        e.mods.cmd = true;
        e.mods.ctrl = !cfg!(target_os = "macos");
        assert!(on_key(&mut s, &e, &mut Tx::default()));
        assert_eq!(s.ui.chat.composer.background.len(), 1);
        assert!(!s.ui.chat.composer.picker.open);
    }

    #[test]
    fn a_new_thread_belongs_to_the_machine_its_draft_sent_from() {
        let mut s = App::new();
        let project = s.state().projects.iter().map(|p| data::s(p, "id").to_owned()).next().unwrap();
        s.navigate(Route::Home { project_id: Some(project) });
        // Auto balance or "Run on" moved the draft to another machine, which is now current.
        s.ui.env.active = "box".into();
        set_text(&mut s, "build it there");
        send_with(&mut s, false, true);
        let launched = s.ui.chat.composer.background.clone();
        assert_eq!(launched.len(), 1, "FAILED: the draft launches a thread");
        s.ui.env.active = crate::env::LOCAL.into();
        assert_eq!(crate::env::owner(&s, &launched[0]), "box", "FAILED: the thread stays with the machine it was sent to");
    }

    #[test]
    fn follow_ups_steer_or_queue_and_the_alternate_key_flips_them() {
        assert_eq!(dispatch_mode(false, true, "queue", true), "auto");
        assert_eq!(dispatch_mode(true, true, "steer", false), "steer");
        assert_eq!(dispatch_mode(true, true, "steer", true), "queue");
        assert_eq!(dispatch_mode(true, true, "queue", false), "queue");
        assert_eq!(dispatch_mode(true, true, "queue", true), "steer");
        assert_eq!(dispatch_mode(true, false, "steer", true), "queue");
    }

    #[test]
    fn prompt_history_checks_the_rendered_edges_of_soft_wrapped_text() {
        struct Editor {
            edit: TextEdit,
            edge: Option<bool>,
        }
        fn view(s: &Editor, _: &mut Cx<Editor>) -> El {
            text_input(&s.edit, theme::TEXT_SM)
                .w(60.0)
                .h(240.0)
                .on_edit(|s: &mut Editor| &mut s.edit)
                .on_input_key(|s: &mut Editor, _, tx| {
                    s.edge = tx.input_at_visual_edge();
                    true
                })
        }
        let prompt = "One two three four five six seven eight nine ten eleven twelve";
        for (caret, key, expected) in [
            (0, Key::Up, true),
            (0, Key::Down, false),
            (prompt.len(), Key::Up, false),
            (prompt.len(), Key::Down, true),
        ] {
            let mut edit = TextEdit::new(prompt);
            edit.set_caret(caret);
            edit.focused = true;
            let mut rt = rune::Runtime::new(Editor { edit, edge: None }, view, (80.0, 260.0), rune::Env::new(true, 1.0));
            rt.frame(0.0);
            rt.key(KeyEvent::from(key));
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.edge, Some(expected));
        }
    }

    #[test]
    fn up_recalls_typed_prompts_newest_first_and_down_returns_to_empty() {
        let messages = json!([
            {"id": "1", "role": "user", "text": "first"},
            {"id": "2", "role": "assistant", "text": "reply"},
            {"id": "3", "role": "user", "text": "Ultrathink:\nsecond"},
            {"id": "4", "role": "user", "text": "second"},
            {"id": "5", "role": "user", "text": "from a task", "scheduledTaskId": "task"},
            {"id": "6", "role": "user", "text": "PLEASE IMPLEMENT THIS PLAN:\n# Plan"},
            {"id": "7", "role": "user", "text": "agent", "createdBy": "agent"},
        ]);
        let entries = history_entries(messages.as_array().unwrap());
        assert_eq!(entries, [("1", "first".to_owned()), ("4", "second".to_owned())]);
        assert_eq!(step_history(&entries, None, "typed", true), None);
        let up = step_history(&entries, None, "", true).unwrap();
        assert_eq!(up, (Some("4".to_owned()), "second".to_owned()));
        let up = step_history(&entries, Some(("4", "second")), "second", true).unwrap();
        assert_eq!(up, (Some("1".to_owned()), "first".to_owned()));
        assert_eq!(step_history(&entries, Some(("1", "first")), "first", true), None);
        assert_eq!(step_history(&entries, Some(("1", "first")), "first", false).unwrap().1, "second");
        assert_eq!(step_history(&entries, Some(("4", "second")), "second", false), Some((None, String::new())));
        // An edited recall is the user's own text again.
        assert_eq!(step_history(&entries, Some(("4", "second")), "second!", true), None);
    }

    #[test]
    fn an_unavailable_model_keeps_its_saved_options_under_readable_labels() {
        assert_eq!(saved_option_label("reasoningEffort"), "Reasoning effort");
        assert_eq!(saved_option_label("variant"), "Reasoning");
        assert_eq!(saved_option_label("thinkingBudget2K"), "Thinking Budget2 K");
        assert_eq!(saved_option_label("fast"), "Fast");
        let select = unavailable_descriptor(&json!({"id": "reasoningEffort", "value": "high"}));
        assert_eq!(select, json!({"id": "reasoningEffort", "label": "Reasoning effort", "type": "select", "options": [{"id": "high", "label": "high"}], "currentValue": "high"}));
        let toggle = unavailable_descriptor(&json!({"id": "fastMode", "value": true}));
        assert_eq!(toggle, json!({"id": "fastMode", "label": "Fast Mode", "type": "boolean", "currentValue": true}));
    }

    #[test]
    fn a_launch_that_fails_out_of_sight_toasts_like_the_web() {
        let mut s = App::new();
        let project = s.state().projects.iter().map(|p| data::s(p, "id").to_owned()).next().unwrap();
        let thread = s.state().threads.iter().map(|t| data::s(t, "id").to_owned()).next().unwrap();
        let draft = Outgoing { key: home_key(&project), draft: json!({"prompt": "ship it"}), fallback: SEND_FAILED };
        let error = json!({"message": "Provider is not ready"});
        let toast = |s: &App| crate::shell::palette::toast_title(s).map(str::to_owned);
        s.navigate(Route::Home { project_id: Some(project.clone()) });

        send_failed(&mut s, Outgoing { key: draft.key.clone(), draft: draft.draft.clone(), fallback: SEND_FAILED }, &error, Some(false));
        assert_eq!(toast(&s), None, "FAILED: a failed launch on its own draft shows only the banner");
        send_failed(&mut s, Outgoing { key: thread.clone(), draft: Value::Null, fallback: SEND_FAILED }, &error, None);
        assert_eq!(toast(&s), None, "FAILED: a failed message to a thread shows only the banner");
        send_failed(&mut s, Outgoing { key: thread.clone(), draft: Value::Null, fallback: "Failed to send plan follow-up." }, &json!({}), None);
        let banner = s.ui.chat.timeline.errors.local.get(&thread).map(String::as_str);
        assert_eq!(banner, Some("Failed to send plan follow-up."), "FAILED: a plan follow-up fails as one");

        send_failed(&mut s, Outgoing { key: draft.key.clone(), draft: draft.draft.clone(), fallback: SEND_FAILED }, &error, Some(true));
        assert_eq!(toast(&s).as_deref(), Some("Background task failed"), "FAILED: a background launch failure toasts");

        s.navigate(Route::Thread(thread.clone()));
        send_failed(&mut s, draft, &error, Some(false));
        assert_eq!(toast(&s).as_deref(), Some("Could not start thread"), "FAILED: a launch failure after leaving its draft toasts");
        assert_eq!(s.ui.chat.composer.drafts.get(&home_key(&project)).map(|d| d.edit.text.as_str()), Some("ship it"), "FAILED: the draft comes back to open");
    }

    #[test]
    fn send_and_compact_say_why_a_read_only_connection_or_a_loading_thread_cannot() {
        let mut s = App::new();
        on_replay_showcase(&mut s);
        draft_mut(&mut s).model = Some(("claudeAgent".into(), "claude-opus-5-5".into()));
        assert_eq!(send_block(&s), None);
        crate::chat::details::set_session(&mut s, Some(Ok(json!({"authenticated": true, "permissions": ["orchestration:read"]}))));
        assert_eq!(send_block(&s).as_deref(), Some(READ_ONLY), "FAILED: a read-only connection cannot send");
        assert_eq!(context::compact_state(&s), Some(Some(READ_ONLY)));
        set_text(&mut s, "hi");
        send(&mut s, false);
        assert_eq!(draft(&s).unwrap().edit.text, "hi", "FAILED: nothing was sent");
        crate::chat::details::set_session(&mut s, None);
        let Route::Thread(id) = s.route.clone() else { panic!("a thread") };
        // A worktree still setting up holds Send until the agent starts or the run queues it.
        let setup = |agent: &str| json!({"threadId": id, "sequence": 1, "phase": "running", "stages": [{"id": "checkout", "status": "done"}, {"id": "agent", "status": agent}]});
        crate::chat::timeline::worktree_setup::hold(&mut s, &id, setup("pending"));
        assert_eq!(send_block(&s).as_deref(), Some("Preparing worktree"), "FAILED: a running setup holds Send");
        crate::chat::timeline::worktree_setup::hold(&mut s, &id, setup("done"));
        assert_eq!(send_block(&s), None, "FAILED: the agent started");
        crate::chat::timeline::worktree_setup::hold(&mut s, &id, setup("pending"));
        if let data::Source::Fixture(state) = &mut s.src
            && let Some(row) = state.threads.iter_mut().find(|t| data::s(t, "id") == id)
        {
            row["activityRunStatus"] = json!("preparing");
        }
        assert_eq!(send_block(&s), None, "FAILED: a preparing run queues the send behind setup");
        if let data::Source::Fixture(state) = &mut s.src {
            state.thread_views.remove(&id);
        }
        assert_eq!(send_block(&s).as_deref(), Some("Messages loading"));
    }

    #[test]
    fn a_request_arriving_mid_typing_waits_until_typing_goes_idle() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut g = TypingGuard::default();
        g.typed("t1", ids(&["old"]), 1_000);
        assert!(g.requests(&ids(&["old", "q1"]), true, 1_400));
        assert!(g.held.contains("q1") && !g.held.contains("old"), "FAILED: only what arrived mid-typing waits");
        g.typed("t1", Vec::new(), 2_000);
        assert!(g.held.contains("q1"), "FAILED: more typing keeps it held");
        assert!(!g.idle(3_499) && g.idle(3_500));
        assert!(g.release() && g.held.is_empty());
        g.typed("t1", ids(&["old", "q1"]), 10_000);
        assert!(!g.requests(&ids(&["old", "q1", "q2"]), false, 10_100), "FAILED: an unfocused composer holds nothing");
        assert!(!g.requests(&ids(&["q3"]), true, 11_500), "FAILED: after 1.5s idle it shows at once");
        g.typed("t1", ids(&[]), 20_000);
        g.requests(&ids(&["q4"]), true, 20_100);
        assert!(g.requests(&[], true, 20_200) && g.held.is_empty(), "FAILED: an answered request drops out");

        // A held question neither shows nor takes the digits.
        let mut s = App::new();
        let thread = s.state().thread_views.iter().find(|(_, v)| data::s(&v.projection["thread"], "title") == "Timeline question fixture").map(|(id, _)| id.clone()).unwrap();
        s.navigate(Route::Thread(thread));
        let request = question::active(&s).map(|a| a.id().to_owned()).unwrap();
        s.ui.chat.composer.typing.held.insert(request);
        assert!(question::active(&s).is_none() && question::editor(&s).is_none());
        assert!(!question::on_key(&mut s, &KeyEvent::from(Key::Text("1".into())), &mut Tx::default()));
        s.ui.chat.composer.typing.release();
        assert!(question::active(&s).is_some());
    }

    #[test]
    fn thread_stop_interrupts_only_a_running_thread() {
        let mut s = App::new();
        if let data::Source::Fixture(state) = &mut s.src {
            state.config.get_or_insert_with(|| json!({}))["keybindings"] = json!([{"command": "thread.stop", "shortcut": {"key": "x", "modKey": true, "shiftKey": true}}]);
        }
        let mut e = KeyEvent::from(Key::Command('x'));
        e.mods.cmd = true;
        e.mods.ctrl = !cfg!(target_os = "macos");
        e.mods.shift = true;
        on_replay_showcase(&mut s);
        assert!(!shortcut(&mut s, &e), "FAILED: an idle thread lets the chord through");
        seed_running(&mut s);
        assert!(shortcut(&mut s, &e), "FAILED: the chord stops the run");
    }

    #[test]
    fn a_cold_claude_session_compacts_before_the_next_send_unless_kept() {
        let mut s = App::new();
        cold_claude_scene(&mut s);
        assert_eq!(context::resume_compaction(&s), Some(240_000.0));
        assert!(!keeps_full_history(&s));
        toggle_full_history(&mut s);
        assert!(keeps_full_history(&s));
        sent(&mut s);
        assert!(!keeps_full_history(&s), "FAILED: Keep lasts one send");
        seed_running(&mut s);
        assert_eq!(context::resume_compaction(&s), None, "FAILED: a running turn is not cold");
        assert!(compact_command("/compact") && compact_command("/COMPACT now") && !compact_command("/compactor"));
        let cmd = compaction_command(None);
        assert_eq!((cmd["text"].as_str(), cmd["idleCompaction"].as_str()), (Some("/compact"), Some("onReturn")));
    }

    #[test]
    fn enter_and_tab_edit_a_markdown_list_in_the_draft() {
        let mut s = App::new();
        on_replay_showcase(&mut s);
        set_text(&mut s, "- one");
        assert!(list_edit(&mut s, lists::enter));
        assert!(list_edit(&mut s, lists::indent));
        assert_eq!(draft(&s).unwrap().edit.text, "- one\n  - ");
        set_text(&mut s, "plain");
        assert!(!list_edit(&mut s, lists::enter));
        s.client_settings.values.insert("planModeEnabled".into(), json!(false));
        let mut shift_tab = KeyEvent::from(Key::Tab);
        shift_tab.mods.shift = true;
        assert!(!on_key(&mut s, &shift_tab, &mut Tx::default()));
        set_text(&mut s, "  - one");
        draft_mut(&mut s).edit.set_selection(0, 7);
        assert!(!list_edit(&mut s, lists::outdent));
        assert_eq!(draft(&s).unwrap().edit.text, "  - one");
    }
}
