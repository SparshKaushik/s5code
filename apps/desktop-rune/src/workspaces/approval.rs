//! `ensureWorktreeLayoutApproved` and its dialog host. Approval records the command text shown.

use super::{Checkout, error_message, request, rows, take};
use crate::{
    App, data, kit,
    theme::{self, AlphaMul, T},
};
use rune::{El, col, row, text};
use serde_json::{Value, json};

type Continue = Box<dyn FnOnce(&mut App)>;

struct Intent {
    checkout: Checkout,
    title: String,
    draft: String,
    proceed: Continue,
}

enum Stage {
    Reading(u64, Intent),
    Asking(u64, Intent, Vec<Value>),
    Saving(u64, Intent),
}

#[derive(Default)]
pub(super) struct Ui {
    stage: Option<Stage>,
}

pub fn busy(s: &App) -> bool {
    s.ui.workspaces.approval.stage.is_some()
}

pub(super) fn policy<'a>(s: &'a App, c: &Checkout) -> Option<&'a str> {
    let config = crate::env::source(s, &c.environment)?
        .state()
        .config
        .as_ref()?;
    let policy = &config["managedPolicy"];
    (policy["limits"]["worktreeLayoutCommands"] == false).then(|| {
        policy["organization"]
            .as_str()
            .unwrap_or("Your organization")
    })
}

pub(super) fn entry(command: &Value, approve: bool) -> Value {
    json!({"kind": command["kind"], "command": if approve { command["command"].clone() } else { Value::Null }})
}

pub(super) fn label(kind: &str) -> &'static str {
    if kind == "create" {
        "Runs when a worktree thread starts, and when its folder is restored"
    } else {
        "Runs when a thread's worktree is removed"
    }
}

pub(super) fn command_text(t: &T, command: &str) -> El {
    text(command.to_owned())
        .font(theme::MONO_XS)
        .color(t.c.foreground)
        .wrap()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .radius(6.0)
        .fill(t.c.muted.alpha_mul(0.4))
        .border(1.0, t.c.border)
}

fn unapproved(response: &Value) -> Vec<Value> {
    rows(response, "commands")
        .iter()
        .filter(|command| command["approved"] == false)
        .cloned()
        .collect()
}

/// Returns true when a check owns the send until the RPC and any prompt have settled.
pub fn check(
    s: &mut App,
    c: Checkout,
    title: String,
    draft: String,
    proceed: impl FnOnce(&mut App) + 'static,
) -> bool {
    if busy(s) {
        return true;
    }
    if !c.can(s, "filesystem:read") || policy(s, &c).is_some() {
        return false;
    }
    let Some(id) = request(s, &c, "workspace.layoutCommands", c.input()) else {
        return false;
    };
    s.ui.workspaces.approval.stage = Some(Stage::Reading(
        id,
        Intent {
            checkout: c,
            title,
            draft,
            proceed: Box::new(proceed),
        },
    ));
    true
}

fn blocked(s: &mut App, intent: &Intent, message: &str) {
    crate::chat::timeline::error_banner::set_local(s, &intent.draft, Some(message));
}

const NO_PERMISSION: &str = "This connection cannot approve the project's worktree commands. Approve them from a client that can use the terminal.";

pub(super) fn poll(s: &mut App) -> bool {
    let (id, reading, checkout) = match s.ui.workspaces.approval.stage.as_ref() {
        Some(Stage::Reading(id, intent)) => (*id, true, intent.checkout.clone()),
        Some(Stage::Saving(id, intent)) => (*id, false, intent.checkout.clone()),
        _ => return false,
    };
    let Some(reply) = take(s, &checkout, id) else {
        return false;
    };
    let Some(Stage::Reading(_, intent) | Stage::Saving(_, intent)) =
        s.ui.workspaces.approval.stage.take()
    else {
        return false;
    };
    if !reading {
        match reply {
            Ok(response) => {
                s.ui.workspaces
                    .reads
                    .insert(super::Read::Layout(intent.checkout.clone()), Ok(response));
                (intent.proceed)(s);
            }
            Err(error) => blocked(
                s,
                &intent,
                &error_message(&error, "Could not approve the worktree layout command."),
            ),
        }
        return true;
    }
    let commands = reply.as_ref().ok().map(unapproved).unwrap_or_default();
    if commands.is_empty() || policy(s, &intent.checkout).is_some() {
        // A failed read leaves the server to enforce its approval at launch.
        (intent.proceed)(s);
    } else if !intent.checkout.can(s, "terminal:operate") {
        blocked(s, &intent, NO_PERMISSION);
    } else if s.ui.env.active == intent.checkout.environment
        && crate::chat::composer::draft_key(s, s.frame_route()) == intent.draft
        && !s.route.is_modal()
    {
        s.ui.workspaces.approval.stage = Some(Stage::Asking(id, intent, commands));
    }
    true
}

fn respond(s: &mut App, request_id: u64, approve: bool) {
    if !matches!(s.ui.workspaces.approval.stage, Some(Stage::Asking(id, ..)) if id == request_id) {
        return;
    }
    let Some(Stage::Asking(_, intent, commands)) = s.ui.workspaces.approval.stage.take() else {
        return;
    };
    if !approve {
        return;
    }
    let c = &intent.checkout;
    if !c.can(s, "terminal:operate") {
        blocked(s, &intent, NO_PERMISSION);
        return;
    }
    if let Some(org) = policy(s, c) {
        let message = format!("{org} turned off project worktree layout commands.");
        blocked(s, &intent, &message);
        return;
    }
    let approvals: Vec<_> = commands
        .iter()
        .map(|command| entry(command, true))
        .collect();
    let Some(id) = request(
        s,
        c,
        "workspace.approveLayoutCommands",
        json!({"projectId": c.project, "approvals": approvals}),
    ) else {
        blocked(
            s,
            &intent,
            "Reconnect before approving the project’s worktree commands.",
        );
        return;
    };
    s.ui.workspaces.approval.stage = Some(Stage::Saving(id, intent));
}

pub fn dialog(s: &App, t: &T, out: &mut Vec<El>) {
    let Some(Stage::Asking(id, intent, commands)) = &s.ui.workspaces.approval.stage else {
        return;
    };
    let id = *id;
    let mut content = col().w_full().gap(12.0);
    for command in commands {
        content = content.child(
            col()
                .gap(4.0)
                .child(
                    text(label(data::s(command, "kind")))
                        .font(theme::TEXT_XS)
                        .color(t.c.muted_foreground)
                        .wrap(),
                )
                .child(command_text(t, data::s(command, "command"))),
        );
    }
    let cancel = kit::Button::new("Cancel")
        .variant("outline")
        .on_press(move |s| respond(s, id, false))
        .build(t);
    let approve = kit::Button::new("Approve and continue")
        .on_press(move |s| respond(s, id, true))
        .build(t);
    kit::Dialog::new(format!("worktree-layout-approval-{id}"), "Let this project run its worktree commands?")
        .alert().open(true).width(640.0).scroll_all()
        .description(format!("{} sets up worktree threads with its own commands from t3.json. They run on this environment's machine with your permissions, outside any agent sandbox. You are asked again whenever their text changes.", intent.title))
        .child(content.child(row().gap(8.0).justify_end().child(cancel).child(approve)))
        .on_close(move |s: &mut App| respond(s, id, false)).build(t, out);
}

pub fn scene(s: &mut App) {
    (crate::shell::SCENES[1].1)(s);
    let intent = Intent {
        checkout: Checkout::new(&s.ui.env.active, "scene"),
        title: "Project workspace".into(),
        draft: "scene".into(),
        proceed: Box::new(|_| {}),
    };
    s.ui.workspaces.approval.stage = Some(Stage::Asking(
        1,
        intent,
        vec![
            json!({"kind": "create", "command": "./scripts/create-worktree", "approved": false}),
            json!({"kind": "remove", "command": "./scripts/remove-worktree", "approved": false}),
        ],
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_keep_the_exact_text_and_revoke_sends_null() {
        let commands = unapproved(&json!({"commands": [
            {"kind": "create", "command": "  setup\npath  ", "approved": false},
            {"kind": "remove", "command": "remove", "approved": true}
        ]}));
        assert_eq!(commands.len(), 1);
        assert_eq!(
            entry(&commands[0], true),
            json!({"kind": "create", "command": "  setup\npath  "})
        );
        assert_eq!(
            entry(&commands[0], false),
            json!({"kind": "create", "command": null})
        );
    }

    #[test]
    fn a_launch_waits_for_the_exact_approval_to_be_saved() {
        let mut app = App::new();
        let (mut net, sent) = s5_net::Net::in_memory_sent("http://local.test");
        net.state_mut().conn = s5_net::Conn::Open;
        net.state_mut().shell_ready = true;
        app.src = crate::data::Source::Live(net);
        let environment = app.ui.env.active.clone();
        crate::settings::permissions::set_session(
            &mut app,
            &environment,
            json!({
                "authenticated": true,
                "permissions": ["filesystem:read", "terminal:operate"]
            }),
        );
        let project = Checkout::new(&environment, "project");
        let draft = crate::chat::composer::draft_key(&app, app.frame_route());
        assert!(check(&mut app, project, "Project".into(), draft, |app| {
            app.ui.shell.panel_open = true
        }));
        let (id, method, input) = sent.requests().pop().unwrap();
        assert_eq!(method, "workspace.layoutCommands");
        assert_eq!(input, json!({"projectId": "project"}));

        app.src.net().unwrap().put_reply(
            id,
            Ok(json!({"commands": [
                {"kind": "create", "command": "  setup\npath  ", "approved": false},
                {"kind": "remove", "command": "remove", "approved": true}
            ]})),
        );
        assert!(poll(&mut app));
        assert!(sent.requests().is_empty());
        assert!(!app.ui.shell.panel_open);

        respond(&mut app, id, true);
        let (save_id, method, input) = sent.requests().pop().unwrap();
        assert_eq!(method, "workspace.approveLayoutCommands");
        assert_eq!(
            input,
            json!({"projectId": "project", "approvals": [
                {"kind": "create", "command": "  setup\npath  "}
            ]})
        );
        assert!(!app.ui.shell.panel_open);
        app.src
            .net()
            .unwrap()
            .put_reply(save_id, Ok(json!({"commands": []})));
        assert!(poll(&mut app));
        assert!(app.ui.shell.panel_open);
        assert!(!busy(&app));
    }

    #[test]
    fn a_stale_answer_cannot_approve_or_cancel_a_later_request() {
        let mut app = App::new();
        scene(&mut app);
        respond(&mut app, 0, true);
        assert!(busy(&app));
        respond(&mut app, 1, false);
        assert!(!busy(&app));
        assert!(app.ui.workspaces.approval.stage.is_none());
    }
}
