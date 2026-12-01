//! ThreadActivityAnnouncer: the open thread's polite live regions. A screen reader hears
//! "Working" when a turn starts, when an approval or a question waits, and how the turn ended;
//! `screenReaderAnnouncements` adds the agent's messages, and each step, in a region of their own.
//! The first state seen of a thread is a silent baseline, so opening or switching threads never
//! replays what already happened.

use std::collections::{HashMap, HashSet};

use rune::{Color, El, LiveRegion, el, text};
use serde_json::Value;

use crate::data::s;
use crate::{App, Route};

/// Client setting `screenReaderAnnouncements`.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Level {
    #[default]
    Status,
    Messages,
    Everything,
}

impl Level {
    fn of(app: &App) -> Self {
        match crate::settings::value(app, "screenReaderAnnouncements").as_str() {
            Some("messages") => Self::Messages,
            Some("everything") => Self::Everything,
            _ => Self::Status,
        }
    }
}

/// `TurnMessage`, without its text, which is only read for the messages spoken.
#[derive(Clone, PartialEq, Debug)]
struct TurnMessage {
    id: String,
    /// The agent stopped writing it and went on working. A turn's closing reply never is.
    finished: bool,
    /// It arrived after the item last seen, unlike history loaded above it.
    fresh: bool,
}

/// `TurnDetail`: what a screen reader can be told about the latest turn beyond its status.
#[derive(Clone, PartialEq, Debug, Default)]
struct Detail {
    /// The step the agent is on, or `None` when its newest output is not a step.
    activity: Option<String>,
    /// The agent's messages in the latest turn, oldest first.
    messages: Vec<TurnMessage>,
    /// The thread's newest item.
    tail: Option<String>,
}

/// `TurnDetailMemory`: each message seen in the turn, and whether it was finished then.
#[derive(Clone, PartialEq, Debug, Default)]
struct DetailMemory {
    activity: Option<String>,
    messages: HashMap<String, bool>,
    tail: Option<String>,
}

const ACTIVITY_MAX_CHARS: usize = 120;
// Nobody listens to a longer message through a live region.
const MESSAGE_MAX_CHARS: usize = 2_000;
// Long enough for a screen reader to finish a short label before the next one.
const ACTIVITY_GAP_MS: i64 = 2_000;
// A polite region queues what it can't say yet, so steps written while a message is still
// being read would all be heard late. They wait this long.
const MESSAGE_HOLD_MS_PER_CHAR: i64 = 50;
const MESSAGE_HOLD_MAX_MS: i64 = 15_000;
/// The heading every agent message has in the timeline.
const MESSAGE_AUTHOR: &str = "T3 Code";
/// Items with the `tool` tone (`projectedWorkEntryTone`); subagents are events.
const TOOL_ITEMS: [&str; 8] =
    ["command_execution", "file_change", "file_search", "web_search", "dynamic_tool", "thread_created", "user_input_request", "approval_request"];

/// `cutText`: up to `max` characters, or `None` when it fits.
fn cut_text(text: &str, max: usize) -> Option<&str> {
    let (at, _) = text.char_indices().nth(max)?;
    // Don't split a combining mark from its base.
    let mut end = at;
    while let Some(c) = text[..end].chars().next_back().filter(|_| text[end..].chars().next().is_some_and(combining)) {
        end -= c.len_utf8();
    }
    Some(&text[..end])
}

fn combining(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// `stepLabel` + `withVerb`: the step as a sentence, or `None` for one that didn't go through.
fn step_label(item: &Value, root: Option<&str>) -> Option<String> {
    let kind = s(item, "type");
    // Reasoning text is never read out.
    if kind == "reasoning" {
        return Some("Thinking".into());
    }
    if matches!(s(item, "status"), "failed" | "declined" | "cancelled" | "interrupted") {
        return None;
    }
    let spoken = if kind == "file_change" {
        // On screen an edit is a path beside an icon.
        match super::rows::array(item, "changes").len() {
            n if n > 1 => format!("Editing {n} files"),
            _ => format!("Editing {}", super::rows::workspace_path(s(item, "fileName"), root)),
        }
    } else {
        let label = super::work::live_label(item, root).split_whitespace().collect::<Vec<_>>().join(" ");
        let lower = label.to_lowercase();
        if matches!(kind, "file_search" | "web_search") && !lower.starts_with("search") {
            if kind == "web_search" { format!("Searching the web for {label}") } else { format!("Searching for {label}") }
        } else {
            label
        }
    };
    if spoken.trim().is_empty() {
        return None;
    }
    Some(match cut_text(&spoken, ACTIVITY_MAX_CHARS) {
        Some(cut) => format!("{cut}…"),
        None => spoken,
    })
}

/// `turnDetail`, read from the thread's items before "Tool calls in chat" hides any, so what is
/// spoken follows the announcement setting alone.
fn turn_detail(items: &[&Value], root: Option<&str>, known_tail: Option<&str>) -> Detail {
    let mut messages = Vec::new();
    // Runs the agent kept working in after the item being looked at.
    let mut continued: HashSet<&str> = HashSet::new();
    let mut activity: Option<Option<String>> = None;
    let mut fresh = true;
    let mut index = items.len() as isize - 1;
    while index >= 0 {
        let item = items[index as usize];
        let kind = s(item, "type");
        let run = s(item, "runId");
        // timelineEntryStartsResponse.
        if (kind == "user_message" && super::work::steer(item).is_none()) || kind == "notification" {
            break;
        }
        index -= 1;
        if known_tail == Some(s(item, "id")) {
            fresh = false;
        }
        if kind == "compaction" {
            activity.get_or_insert_with(|| super::rows::item_active(item).then(|| "Compacting context".to_owned()));
            continue;
        }
        let page = crate::chat::details::html_render::reference(item).is_some();
        if !page && (TOOL_ITEMS.contains(&kind) || kind == "reasoning") {
            continued.insert(run);
            // A request is spoken as the thread's status; once answered, its step goes on.
            if !matches!(kind, "approval_request" | "user_input_request") && activity.is_none() {
                activity = Some(step_label(item, root));
            }
            continue;
        }
        // A reply, plan or rendered page is newer than any step before it.
        if kind == "assistant_message" {
            activity.get_or_insert(None);
            messages.push(TurnMessage { id: s(item, "id").to_owned(), finished: item["streaming"] != true && continued.contains(run), fresh });
            continued.insert(run);
        } else if page || kind == "proposed_plan" {
            activity.get_or_insert(None);
            continued.insert(run);
        }
    }
    // Nothing is known to be new when the item last seen is gone, or there was none.
    let mut tail_known = !fresh;
    if let Some(known) = known_tail {
        while !tail_known && index >= 0 {
            tail_known = s(items[index as usize], "id") == known;
            index -= 1;
        }
    }
    if !tail_known {
        for message in &mut messages {
            message.fresh = false;
        }
    }
    messages.reverse();
    Detail { activity: activity.flatten(), messages, tail: items.last().map(|i| s(i, "id").to_owned()) }
}

/// `nextTurnDetailAnnouncement`: the turn's messages and step a screen reader hears next.
fn next_detail(previous: Option<&DetailMemory>, next: &Detail, level: Level, status: Status) -> (DetailMemory, Vec<String>, Option<String>) {
    let memory = DetailMemory {
        // A step is spoken again after a pause for an approval or a question.
        activity: if status == Status::Working { next.activity.clone() } else { None },
        messages: next.messages.iter().map(|m| (m.id.clone(), m.finished)).collect(),
        tail: next.tail.clone(),
    };
    // A turn that already ended is history, however late its items arrive.
    let Some(previous) = previous.filter(|_| level != Level::Status && status != Status::Idle) else {
        return (memory, Vec::new(), None);
    };
    let messages = next
        .messages
        .iter()
        .filter(|m| m.finished && previous.messages.get(&m.id) != Some(&true) && (m.fresh || previous.messages.contains_key(&m.id)))
        .map(|m| m.id.clone())
        .collect();
    let activity = (level == Level::Everything && memory.activity != previous.activity).then(|| memory.activity.clone()).flatten();
    (memory, messages, activity)
}

/// A spoken message: its plain text, cut where it runs long, after its author.
fn message_text(markdown: &str) -> Option<String> {
    let plain = |text: &str| super::minimap::plain_text(text).split_whitespace().collect::<Vec<_>>().join(" ");
    let text = match cut_text(markdown, MESSAGE_MAX_CHARS) {
        Some(cut) => format!("{} More in the thread.", plain(cut)),
        None => plain(markdown),
    };
    (!text.trim().is_empty()).then(|| format!("{MESSAGE_AUTHOR}: {text}"))
}

/// `asOneAnnouncement`: one write, since a second write to a region replaces the first unheard.
fn as_one(texts: &[String]) -> String {
    let last = texts.len().saturating_sub(1);
    texts
        .iter()
        .enumerate()
        .map(|(at, text)| if at == last || text.ends_with(['.', '!', '?', ':', '…']) { text.clone() } else { format!("{text}.") })
        .collect::<Vec<_>>()
        .join(" ")
}

fn hold_after(text: &str) -> i64 {
    (text.chars().count() as i64 * MESSAGE_HOLD_MS_PER_CHAR).clamp(ACTIVITY_GAP_MS, MESSAGE_HOLD_MAX_MS)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Status {
    Working,
    Approval,
    Input,
    Idle,
}

#[derive(Clone, PartialEq, Debug)]
struct Snapshot {
    status: Status,
    /// The pending approval or question.
    request: Option<String>,
    run: Option<String>,
    run_status: Option<String>,
}

/// The turn under way: its run, `Unknown` until that run shows up, or `None` between turns.
#[derive(Clone, PartialEq, Debug)]
enum Turn {
    None,
    Unknown,
    Run(String),
}

#[derive(Clone, Debug)]
struct Memory {
    snapshot: Snapshot,
    turn: Turn,
    /// The run whose ending is already known, so a stale run is never announced as this turn's.
    settled: Option<String>,
    /// The run shown while idle belongs to the last turn, even if it is still settling.
    idle_run: Option<String>,
}

#[derive(Default)]
pub struct State {
    /// The thread the memory is of.
    thread: Option<String>,
    memory: Option<Memory>,
    said: Option<&'static str>,
    /// Alternates so the same words said twice still change the region's text.
    count: u64,
    /// The level the detail memory was taken at: a new level starts from what the turn holds.
    level: Level,
    detail: Option<DetailMemory>,
    /// The detail last read, so an unchanged thread is not looked at again.
    input: Option<Detail>,
    /// The messages and steps region.
    detail_said: Option<String>,
    detail_count: u64,
    /// When the detail region may take a step without cutting a message off.
    quiet_until: i64,
    /// A step waiting for the region to go quiet; a newer one replaces it.
    waiting: Option<String>,
}

const ACTIVE: [&str; 4] = ["preparing", "starting", "running", "waiting"];
const STARTING: [&str; 3] = ["queued", "preparing", "starting"];

/// runOutcomeText.
fn outcome(status: Option<&str>) -> Option<&'static str> {
    match status? {
        "completed" => Some("Done"),
        "failed" => Some("Failed"),
        "interrupted" | "cancelled" => Some("Stopped"),
        _ => None,
    }
}

/// nextThreadAnnouncement.
fn next(previous: Option<&Memory>, next: Snapshot) -> (Memory, Option<&'static str>) {
    let idle = next.status == Status::Idle;
    let run_status = next.run_status.as_deref();
    // A run still starting while the thread looks idle (a queued message, a resume) is the next turn's.
    let idle_run = if idle && !STARTING.contains(&run_status.unwrap_or("")) { next.run.clone() } else { previous.and_then(|p| p.idle_run.clone()) };
    // A run doing new work; the run left over from the last turn doesn't count.
    let new_run = (!idle && run_status.is_some_and(|s| ACTIVE.contains(&s)) && next.run != idle_run).then(|| next.run.clone()).flatten();
    let Some(previous) = previous else {
        let turn = if idle { Turn::None } else { new_run.map_or(Turn::Unknown, Turn::Run) };
        let settled = outcome(run_status).and(next.run.clone());
        return (Memory { snapshot: next, turn, settled, idle_run }, None);
    };
    let mut memory = Memory { snapshot: next.clone(), idle_run, ..previous.clone() };
    if !idle {
        // Sending can look idle a moment before the run shows; only another run taking over is a new turn.
        let started = previous.turn == Turn::None || (new_run.is_some() && previous.turn != Turn::Unknown && new_run.as_ref().map(|r| Turn::Run(r.clone())) != Some(previous.turn.clone()));
        memory.turn = if started || previous.turn == Turn::Unknown { new_run.map_or(Turn::Unknown, Turn::Run) } else { previous.turn.clone() };
        let same = |status| previous.snapshot.status == status && previous.snapshot.request == next.request;
        let said = match next.status {
            Status::Approval => (!same(Status::Approval)).then_some("Needs approval"),
            Status::Input => (!same(Status::Input)).then_some("Needs your input"),
            _ => started.then_some("Working"),
        };
        return (memory, said);
    }
    // Work can stop a moment before the run settles; the ending waits for the run.
    let ended = outcome(run_status);
    if previous.turn == Turn::None {
        // A run that settled unseen is history too, or the next failed send would claim it.
        if ended.is_some() {
            memory.settled = next.run.clone();
        }
        return (memory, None);
    }
    if run_status == Some("rolled_back") {
        memory.turn = Turn::None;
        memory.settled = next.run.clone();
        return (memory, None);
    }
    let Some(ended) = ended else { return (memory, None) };
    // Work stopped without a new run (a send that failed); the retry is a new turn.
    if next.run == previous.settled {
        memory.turn = Turn::None;
        return (memory, None);
    }
    // The last turn's run settling while this turn waits for its own is not this turn's ending.
    if previous.turn == Turn::Unknown && next.run == previous.idle_run {
        memory.settled = next.run.clone();
        return (memory, None);
    }
    memory.turn = Turn::None;
    memory.settled = next.run.clone();
    (memory, Some(ended))
}

/// announcedRun: a queued message cancelled before it started may be the activity run, but the
/// turn ended however the last run that did run ended.
pub(crate) fn announced_run(projection: &Value) -> Option<&Value> {
    let run = super::error_banner::activity_run(projection)?;
    if s(run, "status") != "cancelled" || !run["startedAt"].is_null() {
        return Some(run);
    }
    super::error_banner::latest_executed(projection["runs"].as_array().map(Vec::as_slice).unwrap_or_default())
}

/// The open thread's activity, or `None` while its detail hasn't loaded.
fn snapshot(app: &App, thread: &str) -> Option<Snapshot> {
    let projection = &app.state().thread_views.get(thread)?.projection;
    // A provider-native subagent's status is its bar's; it has no turns to announce.
    let shell = app.state().threads.iter().find(|t| s(t, "id") == thread).filter(|t| !crate::chat::subagent_bar::native(t))?;
    let run = announced_run(projection);
    let approval = super::requests::pending_approvals(projection).first().map(|r| s(r, "id").to_owned());
    let question = super::question::active(app).map(|q| q.id().to_owned());
    let (status, request) = match (approval, question) {
        (Some(id), _) => (Status::Approval, Some(id)),
        (None, Some(id)) => (Status::Input, Some(id)),
        // A secret request has no runtime request; the shell carries it.
        _ if shell["hasPendingUserInput"] == true => (Status::Input, None),
        _ if !shell["activeRunId"].is_null() || run.is_some_and(|r| ACTIVE.contains(&s(r, "status"))) => (Status::Working, None),
        _ => (Status::Idle, None),
    };
    Some(Snapshot { status, request, run: run.map(|r| s(r, "id").to_owned()), run_status: run.map(|r| s(r, "status").to_owned()) })
}

/// Follows the open thread's activity; a change worth saying replaces a region's text.
pub fn poll(app: &mut App) -> bool {
    let thread = match app.frame_route() {
        Route::Thread(id) => Some(id.clone()),
        _ => None,
    };
    let level = Level::of(app);
    if app.ui.chat.timeline.announcer.thread != thread {
        let state = &mut app.ui.chat.timeline.announcer;
        *state = State { thread: thread.clone(), count: state.count, detail_count: state.detail_count, ..State::default() };
    }
    let Some(snapshot) = thread.as_deref().and_then(|id| snapshot(app, id)) else { return false };
    let state = &app.ui.chat.timeline.announcer;
    let now = crate::data::now_ms();
    let previous_detail = state.detail.as_ref().filter(|_| state.level == level);
    let detail = match (level, thread.as_deref().and_then(|id| app.state().thread_views.get(id))) {
        (Level::Status, _) | (_, None) => Detail::default(),
        (_, Some(view)) => {
            let items = super::lifecycle::items(&view.projection);
            turn_detail(&items, super::workspace_root(app).as_deref(), previous_detail.and_then(|d| d.tail.as_deref()))
        }
    };
    let unchanged = state.level == level && state.memory.as_ref().is_some_and(|m| m.snapshot == snapshot) && state.input.as_ref() == Some(&detail);
    if unchanged {
        // A step that waited for a message to be read goes out once the region is quiet.
        if state.waiting.is_none() || now < state.quiet_until {
            return false;
        }
        let state = &mut app.ui.chat.timeline.announcer;
        state.detail_said = state.waiting.take();
        state.detail_count += 1;
        state.quiet_until = now + ACTIVITY_GAP_MS;
        return true;
    }
    let baseline = state.memory.is_none();
    let (memory, said) = next(state.memory.as_ref(), snapshot.clone());
    let (detail_memory, spoken, activity) = next_detail(previous_detail, &detail, level, snapshot.status);
    let texts: Vec<String> = match thread.as_deref().and_then(|id| app.state().thread_views.get(id)) {
        Some(view) if !spoken.is_empty() => super::lifecycle::items(&view.projection)
            .into_iter()
            .filter(|i| spoken.iter().any(|id| id == s(i, "id")))
            .filter_map(|i| message_text(s(i, "text")))
            .collect(),
        _ => Vec::new(),
    };
    let state = &mut app.ui.chat.timeline.announcer;
    let waiting = state.waiting.take();
    let steps = detail_memory.activity.is_some();
    state.memory = Some(memory);
    state.detail = Some(detail_memory);
    state.level = level;
    state.input = Some(detail);
    if baseline {
        state.quiet_until = 0;
        return false;
    }
    let mut changed = false;
    if !texts.is_empty() {
        // NVDA reads two regions written in the same frame in either order, so a status that
        // lands with a message is read as its last sentence.
        let text = as_one(&[texts, said.map(str::to_owned).into_iter().collect()].concat());
        state.quiet_until = now + hold_after(&text);
        state.detail_said = Some(text);
        state.detail_count += 1;
        changed = true;
    } else if let Some(said) = said {
        state.said = Some(said);
        state.count += 1;
        state.quiet_until = state.quiet_until.max(now + ACTIVITY_GAP_MS);
        changed = true;
    }
    // A waiting step is stale once its step is over or the level no longer reads steps.
    let Some(label) = activity.or(waiting).filter(|_| level == Level::Everything && steps) else { return changed };
    if now >= state.quiet_until {
        state.detail_said = Some(label);
        state.detail_count += 1;
        state.quiet_until = now + ACTIVITY_GAP_MS;
        return true;
    }
    state.waiting = Some(label);
    changed
}

/// The regions, kept in the tree but unseen: zero opacity would drop them from accessibility too.
/// Status has its own, so "Needs approval" landing a moment after a message doesn't replace it.
pub fn view(app: &App) -> El {
    let state = &app.ui.chat.timeline.announcer;
    let region = |said: Option<&str>, count: u64| {
        let words = said.map_or_else(String::new, |w| if count % 2 == 0 { w.to_owned() } else { format!("{w}\u{200b}") });
        text(words).live_region(LiveRegion::Polite).color(Color::TRANSPARENT).single_line()
    };
    el().key("thread-activity-announcer")
        .absolute(0., 0.)
        .w(1.)
        .h(1.)
        .clip_rounded(0.)
        .child(region(state.detail_said.as_deref(), state.detail_count))
        .child(region(state.said, state.count))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(status: Status, request: Option<&str>, run: Option<&str>, run_status: Option<&str>) -> Snapshot {
        Snapshot { status, request: request.map(str::to_owned), run: run.map(str::to_owned), run_status: run_status.map(str::to_owned) }
    }

    /// What is said across `steps`, the first being the silent baseline.
    fn said(steps: &[Snapshot]) -> Vec<Option<&'static str>> {
        let mut memory: Option<Memory> = None;
        steps
            .iter()
            .map(|step| {
                let (m, said) = next(memory.as_ref(), step.clone());
                memory = Some(m);
                said
            })
            .collect()
    }

    #[test]
    fn a_turn_is_announced_starting_waiting_and_ending_once() {
        let idle = snap(Status::Idle, None, Some("r0"), Some("completed"));
        assert_eq!(
            said(&[
                idle.clone(),
                snap(Status::Working, None, None, None),
                snap(Status::Working, None, Some("r1"), Some("running")),
                snap(Status::Approval, Some("a1"), Some("r1"), Some("waiting")),
                snap(Status::Approval, Some("a1"), Some("r1"), Some("waiting")),
                snap(Status::Working, None, Some("r1"), Some("running")),
                snap(Status::Idle, None, Some("r1"), Some("running")),
                snap(Status::Idle, None, Some("r1"), Some("completed")),
            ]),
            [None, Some("Working"), None, Some("Needs approval"), None, None, None, Some("Done")]
        );
    }

    #[test]
    fn opening_a_thread_and_stale_runs_stay_silent() {
        // Opening mid-turn is the baseline; its ending is still this turn's.
        assert_eq!(said(&[snap(Status::Working, None, Some("r1"), Some("running")), snap(Status::Idle, None, Some("r1"), Some("failed"))]), [None, Some("Failed")]);
        // A send that failed before any run: the last run's ending is not repeated.
        assert_eq!(
            said(&[snap(Status::Idle, None, Some("r0"), Some("completed")), snap(Status::Working, None, Some("r0"), Some("completed")), snap(Status::Idle, None, Some("r0"), Some("completed"))]),
            [None, Some("Working"), None]
        );
        // A rolled-back run ends the turn without a word.
        assert_eq!(
            said(&[snap(Status::Idle, None, None, None), snap(Status::Working, None, Some("r1"), Some("running")), snap(Status::Idle, None, Some("r1"), Some("rolled_back"))]),
            [None, Some("Working"), None]
        );
    }

    fn items(values: &[Value]) -> Vec<&Value> {
        values.iter().collect()
    }

    #[test]
    fn the_turn_detail_reads_the_latest_turns_messages_and_step() {
        let values = [
            serde_json::json!({"id": "u0", "type": "user_message", "runId": "r0"}),
            serde_json::json!({"id": "old", "type": "assistant_message", "runId": "r0", "text": "Earlier"}),
            serde_json::json!({"id": "u1", "type": "user_message", "runId": "r1"}),
            serde_json::json!({"id": "a1", "type": "assistant_message", "runId": "r1", "text": "Looking at it."}),
            serde_json::json!({"id": "c1", "type": "command_execution", "runId": "r1", "status": "running", "input": "cargo test"}),
            serde_json::json!({"id": "a2", "type": "assistant_message", "runId": "r1", "text": "Done", "streaming": true}),
        ];
        let detail = turn_detail(&items(&values), None, Some("c1"));
        assert_eq!(detail.activity, None, "a reply is newer than the step before it");
        assert_eq!(detail.tail.as_deref(), Some("a2"));
        assert_eq!(
            detail.messages,
            [
                TurnMessage { id: "a1".into(), finished: true, fresh: false },
                TurnMessage { id: "a2".into(), finished: false, fresh: true },
            ]
        );
        let detail = turn_detail(&items(&values[..5]), None, None);
        assert_eq!(detail.activity.as_deref(), Some("Running cargo"));
        assert!(detail.messages.iter().all(|m| !m.fresh), "nothing is known to be new without a tail");
    }

    #[test]
    fn finished_messages_are_spoken_once_and_steps_only_at_everything() {
        let message = |id: &str, finished: bool| TurnMessage { id: id.into(), finished, fresh: true };
        let first = Detail { activity: Some("Running cargo".into()), messages: vec![message("a1", false)], tail: Some("c1".into()) };
        let (memory, spoken, step) = next_detail(None, &first, Level::Everything, Status::Working);
        assert!(spoken.is_empty() && step.is_none(), "the first look is a baseline");
        let second = Detail { activity: Some("Editing a.rs".into()), messages: vec![message("a1", true)], tail: Some("e1".into()) };
        let (memory, spoken, step) = next_detail(Some(&memory), &second, Level::Everything, Status::Working);
        assert_eq!((spoken, step.as_deref()), (vec!["a1".to_owned()], Some("Editing a.rs")));
        let (_, spoken, step) = next_detail(Some(&memory), &second, Level::Everything, Status::Working);
        assert!(spoken.is_empty() && step.is_none(), "nothing new");
        let (_, spoken, step) = next_detail(Some(&memory), &first, Level::Messages, Status::Working);
        assert!(spoken.is_empty() && step.is_none(), "messages level reads no steps");
        let (_, spoken, _) = next_detail(Some(&memory), &second, Level::Status, Status::Working);
        assert!(spoken.is_empty());
    }

    #[test]
    fn spoken_text_is_one_announcement_cut_where_it_runs_long() {
        assert_eq!(as_one(&["T3 Code: Found it".into(), "Done".into()]), "T3 Code: Found it. Done");
        assert_eq!(as_one(&["Hello?".into(), "Done".into()]), "Hello? Done");
        assert_eq!(message_text("**Fixed** the `bug`").as_deref(), Some("T3 Code: Fixed the bug"));
        assert_eq!(message_text("   "), None);
        let long = "word ".repeat(500);
        assert!(message_text(&long).unwrap().ends_with("More in the thread."));
        assert_eq!(cut_text("abc", 3), None);
        assert_eq!(cut_text("abe\u{301}d", 3), Some("ab"), "a combining mark stays with its letter");
        assert_eq!(hold_after("short"), ACTIVITY_GAP_MS);
        assert_eq!(hold_after(&"x".repeat(10_000)), MESSAGE_HOLD_MAX_MS);
    }
}
