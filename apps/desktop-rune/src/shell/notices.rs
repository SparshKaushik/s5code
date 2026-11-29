//! Web's root toast coordinators that watch every environment: `startHostFreezeToasts` (a host
//! that reports an event-loop stall on reconnect) and `startPermissionUpdateNotices` (a
//! connection still paired with the permissions from before scopes).

use std::collections::HashSet;
use std::rc::Rc;

use serde_json::{Value, json};

use crate::shell::toast::{self as stack, Kind, TIMEOUT_MS};
use crate::{App, Route, env};

/// Web's `t3code:permission-update:v1:<environmentId>` keys, kept as one list of environment ids
/// (the connection's key until its server reports one).
pub const PERMISSION_DISMISSALS: &str = "t3code:permission-update:v1";

/// Scopes a token minted before scoped permissions could carry (`legacyScopes`).
const LEGACY_SCOPES: [&str; 8] = [
    "orchestration:read", "orchestration:operate", "terminal:operate", "review:write",
    "access:read", "access:write", "relay:read", "relay:write",
];
/// The scopes `legacyParents` expand into the newer ones.
const LEGACY_PARENTS: [&str; 3] = ["orchestration:read", "orchestration:operate", "terminal:operate"];

#[derive(Default)]
pub struct Ui {
    /// Stalls already toasted, as `<environment>:<detectedAt>`.
    stalls: HashSet<String>,
    /// Environments asked to re-pair this session.
    asked: HashSet<String>,
}

/// `hostFreezeNotice`: what to say about a server's last event-loop stall.
fn freeze_notice(label: &str, stall: &Value) -> Option<(String, String)> {
    let duration = stall["durationMs"].as_f64()?;
    let cpus = stall["cpuCount"].as_f64().unwrap_or(0.);
    let title = format!("{label} froze for {}s", (duration / 1000.).round());
    let description = match stall["loadAverage"].as_f64() {
        Some(load) if load > cpus => format!("Its CPU is overloaded (load {} on {} cores).", load.round(), cpus),
        _ => format!("T3 Code on {label} was too busy to answer."),
    };
    Some((title, description))
}

/// `sessionHasLegacyPermissions`: granted only scopes from before permissions were split, one of
/// them a parent the client still expands.
fn legacy_permissions(session: &Value) -> bool {
    let Some(permissions) = session["permissions"].as_array() else { return false };
    let has = |scope: &str| permissions.iter().any(|p| p == scope);
    session["authenticated"] == true
        && permissions.iter().all(|p| p.as_str().is_some_and(|p| LEGACY_SCOPES.contains(&p)))
        && LEGACY_PARENTS.iter().any(|parent| has(parent))
}

fn dismissed(s: &App, key: &str) -> bool {
    s.client_settings.values.get(PERMISSION_DISMISSALS).and_then(Value::as_array).is_some_and(|keys| keys.iter().any(|k| k == key))
}

fn dismiss(s: &mut App, key: &str) {
    if dismissed(s, key) {
        return;
    }
    let mut keys = s.client_settings.values.get(PERMISSION_DISMISSALS).and_then(Value::as_array).cloned().unwrap_or_default();
    keys.push(json!(key));
    s.client_settings.values.insert(PERMISSION_DISMISSALS.into(), Value::Array(keys));
    s.client_settings.save();
}

/// `showPermissionNotice`: stays until dismissed; any way it closes keeps it dismissed.
fn ask_to_repair(s: &mut App, dismissal: &str, label: &str) {
    let mut toast = stack::Toast::new(
        format!("Permissions have changed for {label}"),
        Some("This connection still uses the old permissions, so some actions may no longer be available. Pair again using a new link with the permissions you need."),
        Kind::Plain,
    );
    let id = stack::next_id(s);
    let (open, later, close) = (dismissal.to_owned(), dismissal.to_owned(), dismissal.to_owned());
    let not_now: stack::Action = ("Dismiss".into(), false, Rc::new(move |s: &mut App, _: &mut rune::Tx| {
        dismiss(s, &later);
        stack::close(s, id);
    }));
    let settings: stack::Action = ("Open Sharing & access".into(), true, Rc::new(move |s: &mut App, _: &mut rune::Tx| {
        dismiss(s, &open);
        stack::close(s, id);
        s.navigate(Route::Settings("access".into()));
    }));
    let on_close: Rc<dyn Fn(&mut App)> = Rc::new(move |s: &mut App| dismiss(s, &close));
    toast.actions = vec![not_now, settings];
    toast.on_close = Some(on_close);
    toast.stacked = true;
    stack::add(s, toast, None);
}

pub fn poll(s: &mut App) -> bool {
    let mut changed = false;
    for key in env::keys(s) {
        let stall = env::source(s, &key).and_then(|src| src.state().config.as_ref()).map(|c| c["lastEventLoopStall"].clone()).filter(Value::is_object);
        if let Some(stall) = stall {
            let seen = format!("{key}:{}", stall["detectedAt"].as_str().unwrap_or_default());
            if s.ui.shell.notices.stalls.insert(seen)
                && let Some((title, description)) = freeze_notice(&env::label(s, &key), &stall)
            {
                stack::add(s, stack::Toast::new(title, Some(description.as_str()), Kind::Warning), Some(TIMEOUT_MS));
                changed = true;
            }
        }
        let legacy = crate::settings::permissions::reply_on(s, &key).and_then(|r| r.as_ref().ok()).is_some_and(legacy_permissions);
        let id = env::environment_id(s, &key).unwrap_or_else(|| key.clone());
        if legacy && !dismissed(s, &id) && s.ui.shell.notices.asked.insert(key.clone()) {
            let label = env::label(s, &key);
            ask_to_repair(s, &id, &label);
            changed = true;
        }
    }
    changed
}

/// Scenes: a stalled host on an overloaded CPU, or a connection still on the old permissions.
pub(crate) fn scene(s: &mut App, freeze: bool) {
    if !freeze {
        return ask_to_repair(s, "scene", "Build box");
    }
    let stall = json!({"detectedAt": "2026-11-29T10:00:00.000Z", "durationMs": 12400, "loadAverage": 14.6, "cpuCount": 8});
    if let Some((title, description)) = freeze_notice("Build box", &stall) {
        stack::add(s, stack::Toast::new(title, Some(description.as_str()), Kind::Warning), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stall_explains_itself_like_the_web() {
        let overloaded = json!({"detectedAt": "t", "durationMs": 12400, "loadAverage": 14.6, "cpuCount": 8});
        assert_eq!(freeze_notice("Box", &overloaded), Some(("Box froze for 12s".into(), "Its CPU is overloaded (load 15 on 8 cores).".into())));
        let busy = json!({"detectedAt": "t", "durationMs": 3600, "loadAverage": 2.0, "cpuCount": 8});
        assert_eq!(freeze_notice("Box", &busy).map(|n| n.1), Some("T3 Code on Box was too busy to answer.".into()));
        let windows = json!({"detectedAt": "t", "durationMs": 3600, "cpuCount": 8});
        assert_eq!(freeze_notice("Box", &windows).map(|n| n.0), Some("Box froze for 4s".into()), "Windows reports no load");
    }

    #[test]
    fn only_a_session_on_pre_scope_permissions_is_asked_to_pair_again() {
        assert!(legacy_permissions(&json!({"authenticated": true, "permissions": ["orchestration:operate", "terminal:operate"]})));
        assert!(!legacy_permissions(&json!({"authenticated": true, "permissions": ["orchestration:operate", "filesystem:write"]})), "a scoped grant");
        assert!(!legacy_permissions(&json!({"authenticated": true, "permissions": ["access:read"]})), "nothing a parent expands");
        assert!(!legacy_permissions(&json!({"authenticated": true, "scopes": ["orchestration:operate"]})), "an old server without permissions");
        assert!(!legacy_permissions(&json!({"authenticated": false, "permissions": ["orchestration:read"]})));
    }

    #[test]
    fn closing_the_re_pair_notice_any_way_keeps_it_dismissed() {
        let mut s = App::new();
        ask_to_repair(&mut s, "env-a", "Build box");
        assert_eq!(crate::shell::palette::toast_title(&s), Some("Permissions have changed for Build box"));
        let close = stack::newest(&s).and_then(|t| t.on_close.clone()).expect("closing records the dismissal");
        close(&mut s);
        assert!(dismissed(&s, "env-a") && !dismissed(&s, "env-b"));
        ask_to_repair(&mut s, "env-b", "Laptop");
        crate::shell::palette::press_toast_action(&mut s, "Open Sharing & access");
        assert!(dismissed(&s, "env-b"));
        assert_eq!(s.route, Route::Settings("access".into()));
        assert!(stack::newest(&s).is_none_or(|t| !t.title.ends_with("Laptop")), "the notice closes");
    }
}
