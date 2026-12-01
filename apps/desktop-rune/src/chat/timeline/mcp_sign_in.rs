//! McpSignInAction: signs an agent's MCP server in from the notice that says it needs one. The
//! agent keeps the credential; the user approves in a browser, then pastes back the address it
//! lands on, which is often a localhost page on another machine.

use std::collections::HashMap;

use rune::{El, TextEdit, Tx, col, row, text};
use serde_json::{Value, json};

use crate::App;
use crate::data::{s, ts};
use crate::kit::{Button, Dialog, Input};
use crate::theme::{self, T};

const START: &str = "provider.mcpSignIn.start";
const COMPLETE: &str = "provider.mcpSignIn.complete";

#[derive(Clone, PartialEq, Debug)]
enum Phase {
    Starting,
    Ready(String),
    Finishing(String),
    Failed(Option<String>, String),
}

struct SignIn {
    /// `{threadId, providerThreadId, server}`.
    input: Value,
    env: String,
    phase: Phase,
    callback: TextEdit,
    request: Option<u64>,
}

#[derive(Default)]
pub struct State {
    open: Option<SignIn>,
    /// The environment's time of the last sign-in to a server in a thread, by (env, thread, server).
    signed_in: HashMap<(String, String, String), i64>,
}

/// The notice's sign-in target, when it offers one: `{threadId, providerThreadId, server}`.
fn target(item: &Value, thread: &str) -> Option<Value> {
    if s(item, "type") != "system_notice" {
        return None;
    }
    let server = item["mcpSignIn"]["server"].as_str()?;
    let provider_thread = item["providerThreadId"].as_str()?;
    let thread = if s(item, "threadId").is_empty() { thread } else { s(item, "threadId") };
    Some(json!({"threadId": thread, "providerThreadId": provider_thread, "server": server}))
}

fn key(env: &str, input: &Value) -> (String, String, String) {
    (env.to_owned(), s(input, "threadId").to_owned(), s(input, "server").to_owned())
}

/// A notice newer than the last sign-in means the server needs one again.
fn signed_in(state: &State, env: &str, input: &Value, notice_at: Option<i64>) -> bool {
    state.signed_in.get(&key(env, input)).is_some_and(|at| notice_at.is_some_and(|notice| notice <= *at))
}

fn message(cause: &Value) -> String {
    let error = super::link::failure(cause);
    [s(error, "detail"), s(error, "message")].into_iter().map(str::trim).find(|m| !m.is_empty()).unwrap_or("The sign-in didn't finish.").to_owned()
}

fn allowed(app: &App) -> bool {
    crate::settings::permissions::allowed(app, START)
}

fn begin(app: &mut App, input: Value) {
    let env = app.ui.env.active.clone();
    let request = app.src.net().map(|net| net.request(START, input.clone()));
    let phase = if request.is_some() { Phase::Starting } else { Phase::Failed(None, "This environment is not connected.".into()) };
    app.ui.chat.timeline.mcp_sign_in.open = Some(SignIn { input, env, phase, callback: TextEdit::default(), request });
}

fn finish(app: &mut App) {
    let Some(open) = app.ui.chat.timeline.mcp_sign_in.open.as_ref() else { return };
    let (Phase::Ready(url) | Phase::Failed(Some(url), _)) = open.phase.clone() else { return };
    let callback = open.callback.text.trim().to_owned();
    if callback.is_empty() {
        return;
    }
    let mut input = open.input.clone();
    input["callbackUrl"] = json!(callback);
    let Some(request) = app.src.net().map(|net| net.request(COMPLETE, input)) else { return };
    if let Some(open) = app.ui.chat.timeline.mcp_sign_in.open.as_mut() {
        open.phase = Phase::Finishing(url);
        open.request = Some(request);
    }
}

fn close(app: &mut App) {
    // A result that lands after a close changes nothing: its request is forgotten here.
    app.ui.chat.timeline.mcp_sign_in.open = None;
}

fn done(app: &mut App, signed_in_at: Option<i64>) {
    let Some(open) = app.ui.chat.timeline.mcp_sign_in.open.take() else { return };
    let server = s(&open.input, "server").to_owned();
    if let Some(at) = signed_in_at {
        let entry = app.ui.chat.timeline.mcp_sign_in.signed_in.entry(key(&open.env, &open.input)).or_insert(at);
        *entry = (*entry).max(at);
    }
    crate::shell::palette::toast_success(app, &format!("Signed in to {server}"), None);
}

pub fn poll(app: &mut App) -> bool {
    let Some(request) = app.ui.chat.timeline.mcp_sign_in.open.as_ref().and_then(|o| o.request) else { return false };
    let Some(reply) = app.src.net().and_then(|net| net.take_reply(request)) else { return false };
    let Some(open) = app.ui.chat.timeline.mcp_sign_in.open.as_mut() else { return false };
    open.request = None;
    let url = match &open.phase {
        Phase::Finishing(url) => Some(url.clone()),
        _ => None,
    };
    let next = match reply {
        Err(error) => Some(Phase::Failed(url, message(&error))),
        Ok(result) if url.is_some() => return finished(app, ts(&result, "signedInAt")),
        Ok(result) => match result["authorizationUrl"].as_str() {
            Some(link) => Some(Phase::Ready(link.to_owned())),
            None => return finished(app, ts(&result, "signedInAt")),
        },
    };
    if let (Some(open), Some(next)) = (app.ui.chat.timeline.mcp_sign_in.open.as_mut(), next) {
        open.phase = next;
    }
    true
}

fn finished(app: &mut App, signed_in_at: Option<i64>) -> bool {
    done(app, signed_in_at);
    true
}

/// The notice's Sign in button, or that it signed in, when the notice offers one.
pub fn action(app: &App, item: &Value, thread: &str, t: &T) -> Option<El> {
    let input = target(item, thread)?;
    if !allowed(app) {
        return None;
    }
    let state = &app.ui.chat.timeline.mcp_sign_in;
    let notice_at = ts(item, "updatedAt").or_else(|| ts(item, "createdAt"));
    if signed_in(state, &app.ui.env.active, &input, notice_at) {
        return Some(text("Signed in").font(theme::TEXT_SM).color(t.c.success_foreground));
    }
    let server = s(&input, "server").to_owned();
    Some(
        super::inline_button("Sign in", false, t)
            .key(format!("mcp-sign-in-{}", s(item, "id")))
            .label(format!("Sign in to {server}"))
            .on_press(move |app: &mut App| begin(app, input.clone())),
    )
}

pub fn overlays(app: &App, t: &T) -> Vec<El> {
    let mut layers = Vec::new();
    let Some(open) = &app.ui.chat.timeline.mcp_sign_in.open else { return layers };
    let server = s(&open.input, "server");
    let url = match &open.phase {
        Phase::Ready(url) | Phase::Finishing(url) | Phase::Failed(Some(url), _) => Some(url.clone()),
        _ => None,
    };
    let finishing = matches!(open.phase, Phase::Finishing(_));
    let mut body = col().w_full().gap(16.0);
    if open.phase == Phase::Starting {
        body = body.child(text("Starting the sign-in\u{2026}").font(theme::TEXT_SM).color(t.c.muted_foreground));
    }
    if let Some(url) = &url {
        let (open_url, copy_url) = (url.clone(), url.clone());
        body = body
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("Open sign-in page")
                            .variant("outline")
                            .size("sm")
                            .icon(&crate::icons::EXTERNAL_LINK)
                            .build(t)
                            .on_press_tx(move |_: &mut App, tx: &mut Tx| {
                                let _ = tx.open_url(&open_url);
                            }),
                    )
                    .child(
                        Button::new("Copy link")
                            .variant("ghost")
                            .size("sm")
                            .icon(&crate::icons::COPY)
                            .build(t)
                            .on_press_tx(move |_: &mut App, tx: &mut Tx| tx.copy(copy_url.clone())),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(text("Address of the page your browser opened").font(theme::TEXT_SM).color(t.c.foreground))
                    .child(
                        Input::new(&open.callback)
                            .disabled(finishing)
                            .on_edit(|app: &mut App| {
                                &mut app
                                    .ui
                                    .chat
                                    .timeline
                                    .mcp_sign_in
                                    .open
                                    .get_or_insert_with(|| SignIn {
                                        input: Value::Null,
                                        env: String::new(),
                                        phase: Phase::Starting,
                                        callback: TextEdit::default(),
                                        request: None,
                                    })
                                    .callback
                            })
                            .on_submit(|app: &mut App, _| finish(app))
                            .build(t)
                            .key("mcp-sign-in-callback")
                            .spellcheck(false)
                            .single_line(),
                    ),
            );
    }
    if let Phase::Failed(_, message) = &open.phase {
        body = body.child(text(message.clone()).font(theme::TEXT_SM).color(t.c.destructive).role("alert").wrap());
    }
    let retry = url.is_none() && matches!(open.phase, Phase::Failed(..));
    let primary = if retry {
        let input = open.input.clone();
        Button::new("Try again").on_press(move |app: &mut App| begin(app, input.clone())).build(t)
    } else {
        Button::new("Finish sign-in").disabled(url.is_none() || finishing || open.callback.text.trim().is_empty()).on_press(finish).build(t)
    };
    Dialog::new("mcp-sign-in", format!("Sign in to {server}"))
        .open(true)
        .width(512.0)
        .description("Approve access in your browser. It then opens a page that may not load: copy that page's address and paste it here.")
        .on_close(close)
        .child(body)
        .child(row().w_full().gap(8.0).justify_end().child(Button::new("Cancel").variant("outline").on_press(close).build(t)).child(primary))
        .build(t, &mut layers);
    layers
}

/// Scene: a notice asking to sign in, with the dialog at its paste step.
pub fn scene_item(id: &str, thread: &str) -> Value {
    json!({"id": id, "type": "system_notice", "threadId": thread, "providerThreadId": "scene-provider-thread", "status": "completed",
        "message": "The linear MCP server needs you to sign in.", "mcpSignIn": {"server": "linear"},
        "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"})
}

pub fn scene_open(app: &mut App, thread: &str) {
    let input = target(&scene_item("n", thread), thread).expect("sign-in notice");
    app.ui.chat.timeline.mcp_sign_in.open = Some(SignIn {
        input,
        env: app.ui.env.active.clone(),
        phase: Phase::Ready("https://mcp.linear.app/authorize?client_id=t3".into()),
        callback: TextEdit::new("localhost:7777/callback?code=abc"),
        request: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_notice_with_a_provider_thread_offers_a_sign_in() {
        let item = scene_item("n", "t");
        assert_eq!(target(&item, "t"), Some(json!({"threadId": "t", "providerThreadId": "scene-provider-thread", "server": "linear"})));
        let mut bare = item.clone();
        bare["providerThreadId"] = Value::Null;
        assert_eq!(target(&bare, "t"), None);
        assert_eq!(target(&json!({"type": "error", "mcpSignIn": {"server": "x"}, "providerThreadId": "p"}), "t"), None);
    }

    #[test]
    fn a_newer_notice_asks_to_sign_in_again() {
        let mut state = State::default();
        let input = json!({"threadId": "t", "server": "linear"});
        state.signed_in.insert(key("e", &input), 2_000);
        assert!(signed_in(&state, "e", &input, Some(1_000)));
        assert!(signed_in(&state, "e", &input, Some(2_000)));
        assert!(!signed_in(&state, "e", &input, Some(3_000)), "FAILED: a later notice needs a sign-in again");
        assert!(!signed_in(&state, "other", &input, Some(1_000)));
    }

    #[test]
    fn failures_show_the_servers_detail() {
        let fail = json!([{"_tag": "Fail", "error": {"_tag": "ProviderMcpSignInError", "server": "linear", "detail": "The callback address is not the one the sign-in started."}}]);
        assert_eq!(message(&fail), "The callback address is not the one the sign-in started.");
        assert_eq!(message(&json!({})), "The sign-in didn't finish.");
    }
}
