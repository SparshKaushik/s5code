//! Web's `GitHubStarPrompt`: after more than five sent prompts, asks once per session for a star
//! until dismissed, unless the environment's GitHub account already starred the repository. It
//! waits until the user is idle. The thanks comes with a burst of confetti.

use std::rc::Rc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::shell::idle::Idle;
use crate::shell::toast::{self as stack, Kind, Tone};
use crate::{App, env, icons};

/// Separate keys so a count can never undo a dismissal.
pub const SENT_KEY: &str = "t3code:github-star-prompt:sent";
pub const DISMISSED_KEY: &str = "t3code:github-star-prompt:dismissed";
const REPOSITORY: &str = "SparshKaushik/s5code";
const PROMPTS_BEFORE_ASKING: u64 = 5;
const IDLE: Duration = Duration::from_secs(30);
const STAR: &str = "Star on GitHub";
const STARRING: &str = "Starring…";

#[derive(Default)]
enum Phase {
    #[default]
    Off,
    Checking { env: String, request: u64 },
    Waiting { env: String, idle: Idle },
    Starring { env: String, request: u64, toast: u64 },
}

#[derive(Default)]
pub struct Ui {
    shown: bool,
    phase: Phase,
}

/// The server's GitHub account stands in for the user's; it may not be theirs on a shared server.
fn input() -> Value {
    json!({"provider": "github", "host": "github.com", "repository": REPOSITORY})
}

fn dismissed(s: &App) -> bool {
    s.client_settings.values.get(DISMISSED_KEY) == Some(&Value::Bool(true))
}

fn dismiss(s: &mut App) {
    s.client_settings.values.insert(DISMISSED_KEY.into(), Value::Bool(true));
    s.client_settings.save();
}

/// `recordPromptSent`: counts a prompt sent from the composer; true once it is time to ask.
fn count(s: &mut App) -> bool {
    if s.ui.shell.star.shown || dismissed(s) {
        return false;
    }
    let sent = s.client_settings.values.get(SENT_KEY).and_then(Value::as_u64).unwrap_or(0) + 1;
    s.client_settings.values.insert(SENT_KEY.into(), json!(sent));
    s.client_settings.save();
    // A file that cannot be written could not keep a dismissal either, so never ask.
    if sent <= PROMPTS_BEFORE_ASKING || s.client_settings.error.is_some() {
        return false;
    }
    s.ui.shell.star.shown = true;
    true
}

/// The composer's hook after a send.
pub fn prompt_sent(s: &mut App) {
    if !count(s) {
        return;
    }
    let env = s.ui.env.active.clone();
    if let Some(request) = env::net_of(s, &env).map(|net| net.request("sourceControl.starred", input())) {
        s.ui.shell.star.phase = Phase::Checking { env, request };
    }
}

/// `true` when the reply says so; `None` while it hasn't come, `Some(None)` for a failure.
fn reply(s: &mut App, env: &str, request: u64) -> Option<Option<bool>> {
    let Some(net) = env::net_of(s, env) else { return Some(None) };
    Some(net.take_reply(request)?.ok().and_then(|v| v.as_bool()))
}

fn prompt(env: &str, id: u64, starring: bool) -> stack::Toast {
    let mut toast = stack::Toast::new("Enjoying T3 Code?", Some("Give us a star on GitHub to let us know!"), Kind::Plain);
    toast.lead = Some((&icons::STAR, Tone::Warning));
    toast.stacked = true;
    let later: stack::Action = ("Dismiss".into(), false, Rc::new(move |s: &mut App, _: &mut rune::Tx| {
        dismiss(s);
        stack::close(s, id);
    }));
    let env = env.to_owned();
    let star: stack::Action = if starring {
        (STARRING.into(), true, Rc::new(|_: &mut App, _: &mut rune::Tx| {}))
    } else {
        (STAR.into(), true, Rc::new(move |s: &mut App, _: &mut rune::Tx| star_in_place(s, &env, id)))
    };
    toast.actions = vec![later, star];
    if starring {
        toast.disabled = vec![STARRING.into()];
    }
    let on_close: Rc<dyn Fn(&mut App)> = Rc::new(dismiss);
    toast.on_close = Some(on_close);
    toast
}

fn show(s: &mut App, env: &str) {
    let id = stack::next_id(s);
    let toast = prompt(env, id, false);
    stack::add(s, toast, None);
}

/// `starInPlace`.
fn star_in_place(s: &mut App, env: &str, id: u64) {
    let Some(request) = env::net_of(s, env).map(|net| net.request("sourceControl.star", input())) else {
        return open_in_browser(s, id);
    };
    let toast = prompt(env, id, true);
    stack::update(s, id, toast, None);
    s.ui.shell.star.phase = Phase::Starring { env: env.to_owned(), request, toast: id };
}

/// Desktop opens the repository when starring in place fails.
fn open_in_browser(s: &mut App, id: u64) {
    dismiss(s);
    stack::close(s, id);
    crate::settings::auth::open_url(s, &format!("https://github.com/{REPOSITORY}"));
}

/// Thanks in place, as a closing and opening toast would slide.
fn thank(s: &mut App, id: u64) {
    dismiss(s);
    stack::update(s, id, stack::Toast::new("Thanks for the star!", Some("It really helps T3 Code grow."), Kind::Success), Some(5000));
    crate::shell::confetti::burst(s);
}

pub fn poll(s: &mut App, tx: &mut rune::Tx) -> bool {
    let phase = std::mem::take(&mut s.ui.shell.star.phase);
    s.ui.shell.star.phase = match phase {
        Phase::Off => Phase::Off,
        Phase::Checking { env, request } => match reply(s, &env, request) {
            None => Phase::Checking { env, request },
            Some(Some(false)) => Phase::Waiting { env, idle: Idle::start() },
            Some(Some(true)) => {
                dismiss(s);
                Phase::Off
            }
            Some(None) => Phase::Off,
        },
        Phase::Waiting { env, mut idle } => match idle.remaining(s, IDLE) {
            Some(left) => {
                tx.wake_after(left);
                Phase::Waiting { env, idle }
            }
            None => {
                if !dismissed(s) {
                    show(s, &env);
                    return true;
                }
                Phase::Off
            }
        },
        Phase::Starring { env, request, toast } => match reply(s, &env, request) {
            None => Phase::Starring { env, request, toast },
            Some(Some(true)) => {
                thank(s, toast);
                return true;
            }
            Some(_) => {
                open_in_browser(s, toast);
                return true;
            }
        },
    };
    false
}

/// Scenes: the prompt, as asked after the idle wait, or the thanks half a second into its burst.
pub(crate) fn scene(s: &mut App, thanked: bool) {
    let env = s.ui.env.active.clone();
    let id = stack::next_id(s);
    show(s, &env);
    if thanked {
        thank(s, id);
        crate::shell::confetti::scene(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> App {
        let mut s = App::new();
        s.client_settings.values.remove(SENT_KEY);
        s.client_settings.values.remove(DISMISSED_KEY);
        s.client_settings.error = None;
        s
    }

    #[test]
    fn asks_after_the_sixth_prompt_once_a_session_until_dismissed() {
        let mut s = fresh();
        let asked: Vec<bool> = (0..7).map(|_| count(&mut s)).collect();
        assert_eq!(asked, [false, false, false, false, false, true, false], "once per session");
        assert_eq!(s.client_settings.values.get(SENT_KEY), Some(&json!(6)), "the asking session stops counting");
        s.ui.shell.star = Ui::default();
        assert!(count(&mut s), "the next session asks again");
        s.ui.shell.star = Ui::default();
        dismiss(&mut s);
        assert!(!count(&mut s));
        assert_eq!(s.client_settings.values.get(SENT_KEY), Some(&json!(7)), "a dismissal stops counting");
    }

    #[test]
    fn closing_the_prompt_any_way_dismisses_it() {
        let mut s = fresh();
        show(&mut s, "local");
        assert_eq!(crate::shell::palette::toast_title(&s), Some("Enjoying T3 Code?"));
        let close = stack::newest(&s).and_then(|t| t.on_close.clone()).expect("closing records the dismissal");
        close(&mut s);
        assert!(dismissed(&s));
        let mut s = fresh();
        show(&mut s, "local");
        crate::shell::palette::press_toast_action(&mut s, "Dismiss");
        assert!(dismissed(&s) && stack::newest(&s).is_none_or(|t| t.title != "Enjoying T3 Code?"));
    }
}
