//! Web `SecretCheckButton`: asks the server to resolve a committed secret reference
//! (`server.checkSecretSource`), so a typo shows beside the field and not at provider start.

use crate::theme::T;
use crate::{App, icons, kit};
use rune::{El, icon};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
pub struct Ui {
    /// The last check of each field, for the reference it checked.
    checks: HashMap<String, (String, State)>,
    /// Requests in flight: reply id, environment, field, and the reference asked about.
    pending: Vec<(u64, String, String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Checking,
    Resolved,
    Failed(String),
}

fn secret_key(provider: &str, reference: &str) -> String {
    format!("{provider}\u{0}{reference}")
}

/// Contracts `SecretSourceCheckResult`; a failed request reads as unreachable, as on web.
fn outcome(reply: Result<Value, Value>) -> State {
    match reply {
        Ok(result) if result["_tag"] == "Resolved" => State::Resolved,
        Ok(result) => State::Failed(result["detail"].as_str().unwrap_or("The secret could not be read.").to_owned()),
        Err(_) => State::Failed("Could not reach the server".to_owned()),
    }
}

fn state<'a>(s: &'a App, field: &str, provider: &str, reference: &str) -> Option<&'a State> {
    let (checked, state) = s.ui.settings.secret_check.checks.get(field)?;
    (*checked == secret_key(provider, reference)).then_some(state)
}

fn run(s: &mut App, field: &str, provider: &str, reference: &str) {
    let key = super::permissions::target(s);
    let source = json!({"provider": provider, "reference": reference});
    let Some(id) = crate::env::net_of(s, &key).map(|net| net.request("server.checkSecretSource", json!({"source": source}))) else { return };
    let secret = secret_key(provider, reference);
    let ui = &mut s.ui.settings.secret_check;
    ui.checks.insert(field.to_owned(), (secret.clone(), State::Checking));
    ui.pending.push((id, key, field.to_owned(), secret));
}

pub fn poll(s: &mut App) -> bool {
    if s.ui.settings.secret_check.pending.is_empty() {
        return false;
    }
    let mut changed = false;
    for (id, key, field, secret) in std::mem::take(&mut s.ui.settings.secret_check.pending) {
        // `env::drain` hands a parked environment's replies to `App::src`.
        let reply = s.src.net().and_then(|n| n.take_reply(id)).or_else(|| crate::env::net_of(s, &key).and_then(|n| n.take_reply(id)));
        let Some(reply) = reply else {
            s.ui.settings.secret_check.pending.push((id, key, field, secret));
            continue;
        };
        changed = true;
        let ui = &mut s.ui.settings.secret_check;
        // A newer check of another reference in the same field wins.
        if ui.checks.get(&field).is_some_and(|(checked, state)| *checked == secret && *state == State::Checking) {
            ui.checks.insert(field, (secret, outcome(reply)));
        }
    }
    changed
}

/// The check button for `provider`'s `reference` in `field`, where the environment serves the
/// check (`secretSourceCheck`); disabled without settings and provider management.
pub fn button(s: &App, t: &T, field: &str, provider: &str, reference: &str, label: &str, disabled: bool) -> Option<El> {
    let supported = s.state().config.as_ref().is_some_and(|c| c["environment"]["capabilities"]["secretSourceCheck"] == true);
    if !supported {
        return None;
    }
    let can_check = super::permissions::can(s, "settings:write") && super::permissions::can(s, "providers:manage");
    let state = state(s, field, provider, reference);
    let description = match state {
        _ if !can_check => "You cannot check secrets on this environment".to_owned(),
        None => "Check that the secret resolves".to_owned(),
        Some(State::Checking) => "Checking the secret".to_owned(),
        Some(State::Resolved) => "Secret resolved".to_owned(),
        Some(State::Failed(detail)) => detail.clone(),
    };
    let name = match state {
        Some(State::Failed(detail)) => format!("{label} failed: {detail}"),
        Some(State::Resolved) => format!("{label} resolved"),
        _ => label.to_owned(),
    };
    let glyph = match state {
        Some(State::Checking) => icon(&icons::LOADER_CIRCLE, 12.0).color(t.c.muted_foreground),
        Some(State::Resolved) => icon(&icons::CHECK, 12.0).color(t.c.success_foreground),
        Some(State::Failed(_)) => icon(&icons::TRIANGLE_ALERT, 12.0).color(t.c.destructive),
        None => icon(&icons::REFRESH_CW, 12.0).color(t.c.muted_foreground),
    };
    let (field, provider, reference) = (field.to_owned(), provider.to_owned(), reference.to_owned());
    let off = disabled || !can_check || state == Some(&State::Checking);
    let control = kit::Button::new(name)
        .variant("ghost-muted")
        .size("icon-micro")
        .disabled(off)
        .on_press(move |s: &mut App| run(s, &field, &provider, &reference))
        .build(t)
        .child(glyph)
        .help(description);
    Some(control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_replies_read_like_web_secret_check_button() {
        assert_eq!(outcome(Ok(json!({"_tag": "Resolved"}))), State::Resolved);
        assert_eq!(outcome(Ok(json!({"_tag": "Failed", "detail": "No item named token"}))), State::Failed("No item named token".into()));
        assert_eq!(outcome(Err(json!({"message": "socket closed"}))), State::Failed("Could not reach the server".into()));
    }

    #[test]
    fn a_check_belongs_to_the_reference_it_checked() {
        let mut app = App::new();
        app.ui.settings.secret_check.checks.insert("hub".into(), (secret_key("op", "op://a/b/c"), State::Resolved));
        assert_eq!(state(&app, "hub", "op", "op://a/b/c"), Some(&State::Resolved));
        assert_eq!(state(&app, "hub", "op", "op://a/b/d"), None, "editing the reference forgets the result");
    }
}
