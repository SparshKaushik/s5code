//! A report an agent asks to send to the T3 team (FeedbackRequestCard, client-runtime
//! feedbackRequest.ts): the exact preview that leaves the machine, sent or declined by the user.
//! Once answered it folds to one line that opens to what was sent.

use std::collections::{HashMap, HashSet};

use rune::{Cursor, El, col, icon, row, text};
use serde_json::{Value, json};

use crate::App;
use crate::data::s;
use crate::icons;
use crate::theme::{self, AlphaMul, T};

const METHOD: &str = "agentFeedback.answerRequest";
const TITLE: &str = "Feedback for the T3 team";

#[derive(Default)]
pub struct State {
    /// Turn item id -> the answer in flight.
    sending: HashMap<String, u64>,
    errors: HashMap<String, String>,
    /// Cards whose "Include the conversation" switch is on.
    conversation: HashSet<String>,
    /// Answered cards opened to their preview, and previews with their outline open.
    open: HashSet<String>,
    traces: HashSet<String>,
}

/// `feedbackRequestDisplay`: `None` while the card can still be answered here. A request a fork
/// inherited can only be answered in the thread that asked.
fn settled(item: &Value, thread: &str) -> Option<(&'static rune::Icon, &'static str)> {
    match s(item, "feedbackStatus") {
        "pending" if s(item, "threadId").is_empty() || s(item, "threadId") == thread => None,
        "pending" => Some((&icons::LOCK, "Waiting in the original thread")),
        "sent" => Some((&icons::CHECK, "Sent")),
        "declined" => Some((&icons::MINUS, "Not sent")),
        _ => Some((&icons::MINUS, "Closed without sending")),
    }
}

/// `feedbackCardPreview`: exactly what Send sends.
fn card_preview(item: &Value, include_conversation: bool) -> Value {
    let mut preview = item["preview"].clone();
    if include_conversation && item["conversationTrace"].is_object() {
        preview["trace"] = item["conversationTrace"].clone();
    }
    preview
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "bug" => "Bug",
        "confusing" => "Confusing",
        "missing_capability" => "Missing capability",
        "wrong_docs" => "Wrong docs",
        _ => "Other",
    }
}

/// `feedbackPreviewFields`: the report's fields in reading order, empty ones left out.
fn fields(preview: &Value) -> Vec<(&'static str, String)> {
    [
        ("Kind", kind_label(s(preview, "kind")).to_owned()),
        ("About", s(preview, "subject").to_owned()),
        ("Expected", s(preview, "expected").to_owned()),
        ("Happened", s(preview, "actual").to_owned()),
        ("Did instead", s(preview, "workaround").to_owned()),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .collect()
}

fn seconds(ms: i64) -> String {
    if ms < 10_000 { format!("{:.1} s", ms as f64 / 1_000.0) } else { format!("{:.0} s", ms as f64 / 1_000.0) }
}

/// `feedbackTraceLines`: one line per outline entry, and its message text.
fn trace_lines(trace: &Value) -> Vec<(String, Option<String>)> {
    let entries = trace["entries"].as_array().map(Vec::as_slice).unwrap_or_default();
    entries
        .iter()
        .map(|entry| {
            let what = if s(entry, "type") == "tool" {
                let mut parts = vec![entry["tool"].as_str().unwrap_or("tool").to_owned()];
                parts.extend(entry["outcome"].as_str().map(str::to_owned));
                parts.extend(entry["durationMs"].as_i64().map(seconds));
                parts.join(" \u{b7} ")
            } else {
                let speaker = if s(entry, "type") == "user" { "You" } else { "Agent" };
                let count = entry["length"].as_i64().unwrap_or(0);
                format!("{speaker} \u{b7} {count} character{}", if count == 1 { "" } else { "s" })
            };
            (format!("Turn {} \u{b7} {what}", entry["turn"].as_i64().unwrap_or(0)), entry["text"].as_str().map(str::to_owned))
        })
        .collect()
}

/// Counted back to the oldest turn with text, so a newer turn without any is still inside it.
fn text_span(trace: &Value) -> i64 {
    let entries = trace["entries"].as_array().map(Vec::as_slice).unwrap_or_default();
    let oldest = entries.iter().filter(|e| e.get("text").is_some()).filter_map(|e| e["turn"].as_i64()).min();
    oldest.map_or(0, |turn| trace["turns"].as_i64().unwrap_or(0) - turn + 1)
}

/// `feedbackTraceSummary`.
fn trace_summary(trace: &Value) -> String {
    let turns = trace["turns"].as_i64().unwrap_or(0);
    let span = text_span(trace);
    let recent = if turns == 1 { "1 recent turn".to_owned() } else { format!("{turns} recent turns") };
    let text = match span {
        0 => "no message text".to_owned(),
        1 => "message text of the last turn".to_owned(),
        n => format!("message text of the last {n} turns"),
    };
    let cut = if trace["truncated"] == true { ", shortened to fit" } else { "" };
    format!("Outline of {recent}, {text}{cut}")
}

/// `feedbackConversationHint`.
fn conversation_hint(trace: &Value) -> String {
    let span = text_span(trace);
    let turns = if span == 1 { "turn".to_owned() } else { format!("{span} turns") };
    format!("Adds the text of your messages and the agent's replies in the last {turns}.")
}

/// `feedbackRequestFailureMessage`. The error's message is a getter, so it arrives as its reason.
fn failure_message(cause: &Value) -> String {
    let error = super::link::failure(cause);
    let known = match (s(error, "_tag"), s(error, "reason")) {
        ("AgentFeedbackRequestError", "load_failed") => "Could not load the feedback report.",
        ("AgentFeedbackRequestError", "not_found") => "This feedback report no longer exists.",
        ("AgentFeedbackRequestError", "already_answered") => "This feedback report was already answered.",
        ("AgentFeedbackRequestError", "feedback_off") => "Agent feedback is off, so this report was not sent.",
        ("AgentFeedbackRequestError", "record_failed") => "Could not record your answer.",
        _ => "Could not send your answer. Try again.",
    };
    known.to_owned()
}

fn can_answer(app: &App) -> bool {
    crate::settings::permissions::allowed(app, METHOD)
}

fn answer(app: &mut App, item: &Value, thread: &str, reply: &str) {
    let id = s(item, "id").to_owned();
    if app.ui.chat.timeline.feedback.sending.contains_key(&id) || !can_answer(app) {
        return;
    }
    let include = app.ui.chat.timeline.feedback.conversation.contains(&id);
    let thread = if s(item, "threadId").is_empty() { thread } else { s(item, "threadId") };
    let input = json!({"threadId": thread, "turnItemId": id, "answer": reply, "includeConversation": include});
    let Some(net) = app.src.net() else { return };
    let request = net.request(METHOD, input);
    let ui = &mut app.ui.chat.timeline.feedback;
    ui.sending.insert(id.clone(), request);
    ui.errors.remove(&id);
}

pub fn poll(app: &mut App) -> bool {
    let Some(net) = app.src.net() else { return false };
    let ui = &mut app.ui.chat.timeline.feedback;
    let mut changed = false;
    ui.sending.retain(|id, request| {
        let Some(reply) = net.take_reply(*request) else { return true };
        changed = true;
        if let Err(error) = reply {
            ui.errors.insert(id.clone(), failure_message(&error));
        }
        false
    });
    changed
}

fn toggle(set: &mut HashSet<String>, id: &str) {
    if !set.remove(id) {
        set.insert(id.to_owned());
    }
}

fn preview_view(app: &App, t: &T, id: &str, preview: &Value) -> El {
    let mut out = col().w_full().min_w(0.0).gap(8.0);
    let mut grid = col().w_full().gap(4.0);
    for (label, value) in fields(preview) {
        grid = grid.child(
            row()
                .w_full()
                .gap(12.0)
                .child(text(label).font(theme::TEXT_SM).color(t.c.muted_foreground).w(84.0))
                .child(text(value).font(theme::TEXT_SM).color(t.c.foreground).wrap().selectable(true).grow(1.0).min_w(0.0)),
        );
    }
    out = out.child(grid);
    let trace = &preview["trace"];
    if trace.is_object() {
        let open = app.ui.chat.timeline.feedback.traces.contains(id);
        let owned = id.to_owned();
        out = out.child(
            row()
                .key(format!("feedback-trace-{id}"))
                .gap(4.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .role("button")
                .expanded(open)
                .child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 14.0).color(t.c.muted_foreground))
                .child(text(trace_summary(trace)).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap().shrink())
                .on_press(move |app: &mut App| toggle(&mut app.ui.chat.timeline.feedback.traces, &owned)),
        );
        if open {
            let mut list = col().w_full().max_h(320.0).scroll(rune::ScrollSpec { stick_bottom: false }).gap(4.0).pt(4.0);
            for (line, body) in trace_lines(trace) {
                let mut entry = col().w_full().min_w(0.0).child(text(line).font(theme::mono(theme::TEXT_XS)).color(t.c.muted_foreground));
                if let Some(body) = body {
                    entry = entry.child(text(body).font(theme::mono(theme::TEXT_XS)).color(t.c.foreground).wrap().selectable(true).pt(2.0).pb(4.0));
                }
                list = list.child(entry);
            }
            out = out.child(list);
        }
    }
    out
}

pub fn view(app: &App, item: &Value, thread: &str, t: &T) -> El {
    let id = s(item, "id").to_owned();
    let ui = &app.ui.chat.timeline.feedback;
    if let Some((glyph, label)) = settled(item, thread) {
        let open = ui.open.contains(&id);
        let owned = id.clone();
        let line = row()
            .key(format!("feedback-{id}"))
            .w_full()
            .gap(8.0)
            .px(4.0)
            .py(4.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .role("button")
            .expanded(open)
            .child(icon(glyph, 14.0).color(t.c.icon_muted))
            .child(text(format!("{TITLE} \u{b7} {label}")).font(theme::TEXT_SM).color(t.c.muted_foreground).truncate().shrink())
            .child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 14.0).color(t.c.icon_muted))
            .on_press(move |app: &mut App| toggle(&mut app.ui.chat.timeline.feedback.open, &owned));
        let mut out = col().w_full().child(line);
        if open {
            out = out.child(col().w_full().pl(20.0).pt(8.0).pb(4.0).child(preview_view(app, t, &id, &item["preview"])));
        }
        return out;
    }
    let busy = ui.sending.contains_key(&id);
    let allowed = can_answer(app);
    let disabled = busy || !allowed;
    let include = ui.conversation.contains(&id);
    let mut card = col()
        .key(format!("feedback-{id}"))
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .padding(16.0)
        .radius(12.0)
        .border(1.0, t.c.border.alpha_mul(0.6))
        .fill(t.c.card)
        .role("region")
        .label(TITLE)
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::MESSAGE_SQUARE, 14.0).color(t.c.icon_muted))
                        .child(text("Send this report to the T3 team?").font(theme::SM_MEDIUM).color(t.c.foreground)),
                )
                .child(
                    text("This is everything that leaves your machine. Nothing is sent unless you press Send.")
                        .font(theme::TEXT_XS)
                        .color(t.c.muted_foreground)
                        .wrap(),
                ),
        );
    let trace = &item["conversationTrace"];
    if trace.is_object() {
        let owned = id.clone();
        card = card.child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text("Include the conversation").font(theme::TEXT_SM).color(t.c.foreground))
                        .child(text(conversation_hint(trace)).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap()),
                )
                .child(
                    crate::kit::Switch::new(include)
                        .label("Include the conversation")
                        .hide_label()
                        .disabled(disabled)
                        .on_toggle(move |app: &mut App| toggle(&mut app.ui.chat.timeline.feedback.conversation, &owned))
                        .build(&crate::kit::theme(t)),
                ),
        );
    }
    card = card.child(preview_view(app, t, &id, &card_preview(item, include)));
    if let Some(error) = ui.errors.get(&id) {
        card = card.child(text(error.clone()).font(theme::TEXT_XS).color(t.c.destructive).role("alert").wrap());
    } else if !allowed {
        card = card.child(text("Only someone who can run agents on this machine can send or decline it.").font(theme::TEXT_XS).color(t.c.muted_foreground).wrap());
    }
    let (decline_item, decline_thread) = (item.clone(), thread.to_owned());
    let (send_item, send_thread) = (item.clone(), thread.to_owned());
    card.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .justify_end()
            .child(
                crate::kit::Button::new("Don't send")
                    .variant("ghost-muted")
                    .size("sm")
                    .disabled(disabled)
                    .on_press(move |app: &mut App| answer(app, &decline_item, &decline_thread, "decline"))
                    .build(t),
            )
            .child(
                crate::kit::Button::new("Send")
                    .size("sm")
                    .disabled(disabled)
                    .on_press(move |app: &mut App| answer(app, &send_item, &send_thread, "send"))
                    .build(t),
            ),
    )
}

/// A report with a conversation outline, as a scene's turn item.
pub fn scene_item(id: &str, thread: &str, status: &str) -> Value {
    json!({
        "id": id, "type": "feedback_request", "threadId": thread, "status": if status == "pending" { "waiting" } else { "completed" },
        "feedbackStatus": status,
        "preview": {
            "kind": "bug", "subject": "html_render", "expected": "The preview opens beside the chat.",
            "actual": "The tool returned before the page loaded.", "workaround": "Opened the file in the browser panel.",
            "trace": {"turns": 3, "textTurns": 0, "truncated": false, "entries": [
                {"turn": 1, "type": "user", "length": 42},
                {"turn": 2, "type": "tool", "tool": "html_render", "outcome": "error", "durationMs": 2400},
                {"turn": 3, "type": "assistant", "length": 180}
            ]}
        },
        "conversationTrace": {"turns": 3, "textTurns": 1, "truncated": false, "entries": [
            {"turn": 3, "type": "assistant", "length": 180, "text": "The preview tool failed, so I opened the page in the browser panel instead."}
        ]}
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_settles_by_status_and_a_fork_waits_for_the_original() {
        let pending = json!({"feedbackStatus": "pending", "threadId": "origin"});
        assert!(settled(&pending, "origin").is_none());
        assert_eq!(settled(&pending, "fork").map(|(_, l)| l), Some("Waiting in the original thread"));
        assert_eq!(settled(&json!({"feedbackStatus": "sent"}), "t").map(|(_, l)| l), Some("Sent"));
        assert_eq!(settled(&json!({"feedbackStatus": "declined"}), "t").map(|(_, l)| l), Some("Not sent"));
        assert_eq!(settled(&json!({"feedbackStatus": "cancelled"}), "t").map(|(_, l)| l), Some("Closed without sending"));
    }

    #[test]
    fn send_carries_the_conversation_only_when_included() {
        let item = scene_item("f", "t", "pending");
        assert_eq!(card_preview(&item, false)["trace"]["textTurns"], 0);
        assert_eq!(card_preview(&item, true)["trace"]["textTurns"], 1);
        let labels: Vec<_> = fields(&item["preview"]).into_iter().map(|(l, _)| l).collect();
        assert_eq!(labels, ["Kind", "About", "Expected", "Happened", "Did instead"]);
        let bare = json!({"kind": "other", "subject": "x", "expected": "", "actual": "y", "workaround": ""});
        assert_eq!(fields(&bare).len(), 3);
    }

    #[test]
    fn the_outline_reads_like_web() {
        let item = scene_item("f", "t", "pending");
        let lines = trace_lines(&item["preview"]["trace"]);
        assert_eq!(lines[0].0, "Turn 1 \u{b7} You \u{b7} 42 characters");
        assert_eq!(lines[1].0, "Turn 2 \u{b7} html_render \u{b7} error \u{b7} 2.4 s");
        assert_eq!(trace_summary(&item["preview"]["trace"]), "Outline of 3 recent turns, no message text");
        assert_eq!(trace_summary(&item["conversationTrace"]), "Outline of 3 recent turns, message text of the last turn");
        assert_eq!(conversation_hint(&item["conversationTrace"]), "Adds the text of your messages and the agent's replies in the last turn.");
    }

    #[test]
    fn only_known_errors_reach_the_card() {
        let fail = |error: Value| json!([{"_tag": "Fail", "error": error}]);
        assert_eq!(failure_message(&fail(json!({"_tag": "AgentFeedbackRequestError", "reason": "feedback_off"}))), "Agent feedback is off, so this report was not sent.");
        assert_eq!(failure_message(&fail(json!({"_tag": "ParseError", "message": "x"}))), "Could not send your answer. Try again.");
    }
}
