//! Web `DeviceSetup` and `DeviceHostUpdates`: the panel's three setup steps while this environment
//! hasn't finished device onboarding or has its hub off, and each host's tools installing,
//! starting or failed.

use rune::{El, col, el, icon, row, text};
use serde_json::{Value, json};

use crate::theme::{self, AlphaMul, T};
use crate::{App, data, icons, kit};

const STEPS: [&str; 3] = ["Device hub", "Simulators", "Agent access"];
const HUB_DESCRIPTION: &str = "Enable this environment to open simulators and emulators, whether they run here or on a remote device host.";
const AGENT_DESCRIPTION: &str = "Allow new agent sessions in this environment to start and control local and remote devices, with required tools set up automatically.";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pending {
    Hub,
    Check,
    Agent,
    Complete,
}

#[derive(Default)]
pub struct Setup {
    step: usize,
    /// Web's `pending`: the `device.configure` or `device.list` call in flight and what it is for.
    pending: Option<(Pending, u64)>,
    /// `DeviceHostUpdates`' Retry in flight, by host.
    retrying: Option<(String, u64)>,
}

impl Setup {
    /// A setup opened on `step`, for scenes.
    pub fn at(step: usize) -> Self {
        Self { step, ..Self::default() }
    }

    /// Web's `WizardSteps` and footer: a step opens only backwards, or forwards by Continue once
    /// the hub can serve devices, and never while a change is applying.
    pub fn go(&mut self, step: usize, state: &Value) -> bool {
        let (_, busy) = readiness(state);
        let allowed = step < STEPS.len() && self.pending.is_none() && !busy && (step <= self.step || (step == self.step + 1 && can_proceed(state)));
        if allowed {
            self.step = step;
        }
        allowed
    }
}

/// Web `deviceHubReadiness`: `hostStatus` is only this machine's hub, so a ready remote host counts.
pub fn readiness(state: &Value) -> (bool, bool) {
    let statuses: Vec<&str> = state["hostStatuses"].as_object().into_iter().flatten().map(|(_, s)| data::s(s, "status")).collect();
    let own = data::s(state, "hostStatus");
    let ready = own == "ready" || statuses.contains(&"ready");
    let busy = !ready && std::iter::once(own).chain(statuses).any(|s| matches!(s, "installing" | "starting"));
    (ready, busy)
}

fn hosts(state: &Value) -> impl Iterator<Item = &Value> {
    state["hosts"].as_array().into_iter().flatten()
}

fn enabled(state: &Value) -> bool {
    state["hostStatus"] != "disabled"
}

fn local_platforms_unavailable(state: &Value) -> bool {
    hosts(state).any(|h| h["kind"] == "local" && !h["platforms"].as_array().into_iter().flatten().any(|p| p["available"] == true))
}

/// Web's `canProceed`: this server's own hub never becomes ready where it can't run simulators,
/// so a ready remote host, or remote hosts being the only option, is enough.
fn can_proceed(state: &Value) -> bool {
    enabled(state) && (readiness(state).0 || local_platforms_unavailable(state))
}

/// Web `platformSetupStatus`: whether `platform` can open devices, and why.
pub fn platform_status(state: &Value, platform: &str) -> (bool, String) {
    let ios = platform == "ios";
    let name = if ios { "iOS" } else { "Android" };
    let has_devices = state["devices"].as_array().into_iter().flatten().any(|d| d["platform"] == platform);
    let uncertain = state["hostStatuses"].as_object().into_iter().flatten().any(|(_, s)| s["status"] == "ready" && s["androidDiscoveryIncomplete"] == true);
    if !ios && !has_devices && uncertain {
        return (false, "The Android device list may be incomplete. Check the device host and try again.".into());
    }
    let offers: Vec<(&Value, &Value)> = hosts(state).flat_map(|h| h["platforms"].as_array().into_iter().flatten().filter(|p| p["platform"] == platform).map(move |p| (h, p))).collect();
    let supporting: Vec<&Value> = offers.iter().filter(|(_, p)| p["available"] == true).map(|(h, _)| *h).collect();
    if supporting.is_empty() {
        let reason = offers.first().and_then(|(_, p)| p["reason"].as_str());
        return (false, reason.map_or_else(|| format!("{name} support was not detected."), str::to_owned));
    }
    let host_ready = |h: &&Value| state["hostStatuses"][data::s(h, "id")]["status"] == "ready" || (h["kind"] == "local" && state["hostStatus"] == "ready");
    if supporting.iter().any(host_ready) && !has_devices {
        let message = if ios {
            "Xcode is installed, but no iOS Simulator is available. Install a runtime in Xcode Settings \u{2192} Components."
        } else {
            "The Android SDK is installed, but no virtual device exists. Create one in Android Studio \u{2192} Device Manager."
        };
        return (false, message.into());
    }
    let remote = supporting.iter().all(|h| h["kind"] != "local").then(|| supporting[0]);
    let location = remote.map(|h| format!(" on {}", data::s(h, "label"))).unwrap_or_default();
    let message = match remote {
        Some(h) if h["kind"] == "eas" => format!("{} starts {} in the cloud with EAS Simulator.", data::s(h, "label"), if ios { "iOS Simulators" } else { "Android emulators" }),
        _ if ios => format!("Xcode and iOS Simulator are available{location}."),
        _ => format!("The Android SDK and Emulator are available{location}."),
    };
    (true, message)
}

/// Web `DeviceHubSetupStatus` (full labels): a spinner while applying, a check once ready.
fn hub_status(state: &Value, pending: bool) -> Option<(bool, &'static str)> {
    if pending {
        let label = match data::s(state, "hostStatus") {
            "installing" => "Installing device hub\u{2026}",
            "starting" => "Starting device hub\u{2026}",
            _ => "Updating device hub\u{2026}",
        };
        return Some((true, label));
    }
    readiness(state).0.then_some((false, "Device hub is ready."))
}

/// Web `AgentDeviceSetupStatus` (full labels).
fn agent_status(state: &Value, pending: bool) -> Option<(bool, &'static str)> {
    if pending {
        let label = match data::s(state, "hostStatus") {
            "installing" => "Installing agent tools\u{2026}",
            "starting" => "Starting agent tools\u{2026}",
            _ => "Updating agent access\u{2026}",
        };
        return Some((true, label));
    }
    (state["agentAccessEnabled"] == true && readiness(state).0 && hosts(state).any(|h| h["agentDeviceInstalled"] == true)).then_some((false, "Agent tools are ready."))
}

fn status_line((spinning, label): (bool, &str), t: &T) -> El {
    let glyph = if spinning { kit::Spinner::new().size("xs").tone("muted").build(&kit::theme(t)) } else { icon(&icons::CHECK, 12.).color(t.c.success_foreground) };
    row().role("status").gap(8.).center_y().child(glyph).child(text(label.to_owned()).font(theme::TEXT_XS).color(t.c.muted_foreground))
}

fn muted(label: impl Into<String>, t: &T) -> El {
    text(label.into()).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap()
}

fn request(app: &mut App, method: &str, payload: Value) -> Option<u64> {
    app.src.net().map(|n| n.request(method, payload))
}

fn configure(app: &mut App, kind: Pending, input: Value) {
    if !can_configure(app) {
        return;
    }
    if let Some(id) = request(app, "device.configure", input) {
        app.ui.panel.device.setup.pending = Some((kind, id));
    }
}

/// Web `useEnvironmentScope(environmentId, AuthSettingsWriteScope)`.
fn can_configure(app: &App) -> bool {
    crate::settings::permissions::can_on(app, &app.ui.env.active, "settings:write")
}

fn go(app: &mut App, step: usize) {
    let Some(state) = super::state(app).cloned() else { return };
    app.ui.panel.device.setup.go(step, &state);
}

/// Web's Cancel: the setup's surface closes, as dismissing its dialog does.
fn cancel(app: &mut App) {
    if let Some(surface) = app.ui.panel.active.filter(|&s| super::super::tabs::is_device(app, s)) {
        super::super::close(app, surface);
    }
}

pub fn poll(app: &mut App) -> bool {
    let mut changed = false;
    if let Some((kind, id)) = app.ui.panel.device.setup.pending
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        app.ui.panel.device.setup.pending = None;
        // The wizard's own check reports nothing (`reportFailure: false`); its result is the list.
        if let Err(e) = reply
            && kind != Pending::Check
        {
            let detail = crate::shell::palette::error_message(&e, "Could not update device settings.");
            crate::shell::palette::toast_error_brief(app, "Device settings not saved", Some(&detail));
        }
        changed = true;
    }
    if let Some((_, id)) = app.ui.panel.device.setup.retrying.clone()
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        app.ui.panel.device.setup.retrying = None;
        if let Err(e) = reply {
            let detail = crate::shell::palette::error_message(&e, "Could not retry the device host.");
            crate::shell::palette::toast_error_brief(app, "Device host retry failed", Some(&detail));
        }
        changed = true;
    }
    changed
}

/// Web `DeviceHostUpdates`: each host installing, starting or failed, with Retry where the server
/// supports it.
pub fn host_updates(state: &Value, setup: &Setup, t: &T) -> Vec<El> {
    if state["hostStatus"] == "disabled" {
        return vec![];
    }
    hosts(state)
        .filter_map(|host| {
            let id = data::s(host, "id").to_owned();
            let status = &state["hostStatuses"][id.as_str()];
            let kind = status["status"].as_str().filter(|k| matches!(*k, "installing" | "starting" | "failed"))?;
            let failed = kind == "failed";
            let detail = status["detail"].as_str().unwrap_or(match kind {
                "failed" => "Device support could not start.",
                "installing" => "Installing device tools\u{2026}",
                _ => "Starting device tools\u{2026}",
            });
            let mut body = col().grow(1.).min_w(0.).child(text(data::s(host, "label").to_owned()).font(theme::XS_MEDIUM).color(t.c.foreground)).child(muted(detail, t));
            if failed {
                body = body.child(muted("Check the host connection and network access, then retry. Your device settings are saved.", t).mt(4.));
            }
            let retry = (failed && state["supportsHostRetry"] == true).then(|| {
                let retrying = setup.retrying.as_ref().is_some_and(|(h, _)| *h == id);
                let host = id.clone();
                kit::Button::new(if retrying { "Retrying\u{2026}" } else { "Retry" })
                    .variant("outline")
                    .size("compact")
                    .disabled(setup.retrying.is_some())
                    .on_press(move |s: &mut App| {
                        if let Some(request) = request(s, "device.list", json!({"retryHostId": host})) {
                            s.ui.panel.device.setup.retrying = Some((host.clone(), request));
                        }
                    })
                    .build(t)
            });
            Some(
                row()
                    .key(format!("device-host-update-{id}"))
                    .w_full()
                    .role(if failed { "alert" } else { "status" })
                    .items_start()
                    .gap(12.)
                    .px(12.)
                    .py(8.)
                    .radius(6.)
                    .border(1., t.c.border.alpha_mul(0.6))
                    .child(body)
                    .children(retry),
            )
        })
        .collect()
}

/// Web `WizardSteps`: numbered steps, the ones already passed pressable.
fn steps(setup: &Setup, state: &Value, t: &T) -> El {
    let (_, busy) = readiness(state);
    let mut chips = row().gap(6.).center_y().flex_wrap();
    for (i, name) in STEPS.into_iter().enumerate() {
        if i > 0 {
            chips = chips.child(el().w(16.).h(1.).fill(t.c.border));
        }
        let lit = i <= setup.step;
        let mut chip = row()
            .gap(6.)
            .center_y()
            .child(row().size(18., 18.).center().radius(9.).fill(if lit { t.c.primary } else { t.c.muted }).child(text((i + 1).to_string()).font(theme::XS_MEDIUM).color(if lit { t.c.primary_foreground } else { t.c.muted_foreground })))
            .child(text(name).font(theme::XS_MEDIUM).color(if i == setup.step { t.c.foreground } else { t.c.muted_foreground }));
        if i < setup.step && !busy && setup.pending.is_none() {
            chip = chip.role("button").label(name).cursor(rune::Cursor::Pointer).on_press(move |s: &mut App| go(s, i));
        }
        chips = chips.child(chip);
    }
    chips
}

fn platform_card(name: &str, (ready, message): (bool, String), t: &T) -> El {
    let glyph = icon(if ready { &icons::CHECK } else { &icons::CIRCLE_ALERT }, 16.).color(if ready { t.c.success_foreground } else { t.c.muted_foreground });
    row()
        .w_full()
        .gap(8.)
        .items_start()
        .px(12.)
        .py(8.)
        .radius(6.)
        .border(1., t.c.border.alpha_mul(0.6))
        .child(glyph.mt(2.))
        .child(col().grow(1.).min_w(0.).child(text(name.to_owned()).font(theme::SM_MEDIUM).color(t.c.foreground)).child(muted(message, t)))
}

fn section(title: &str, children: Vec<El>, t: &T) -> El {
    col().w_full().gap(12.).child(text(title.to_owned()).font(theme::SM_MEDIUM).color(t.c.foreground)).children(children)
}

/// A setting's description beside its switch.
fn toggle_row(description: &str, switch: El, t: &T) -> El {
    row().w_full().gap(16.).items_start().child(text(description.to_owned()).font(theme::TEXT_SM).color(t.c.muted_foreground).wrap().grow(1.).min_w(0.)).child(switch)
}

pub fn view(app: &App, state: &Value, t: &T) -> El {
    let setup = &app.ui.panel.device.setup;
    let pending = setup.pending.map(|(kind, _)| kind);
    let applying = pending.is_some();
    let (_, busy) = readiness(state);
    let on = enabled(state);
    let allowed = can_configure(app);
    let k = kit::theme(t);
    let mut body = col().w_full().gap(16.).children(host_updates(state, setup, t));

    if setup.step == 0 {
        let hub = kit::Switch::new(on)
            .label("Enable device hub")
            .hide_label()
            .disabled(!allowed || busy || applying)
            .on_toggle(move |s: &mut App| {
                let mut input = json!({"enabled": !on});
                if on {
                    input["agentAccessEnabled"] = json!(false);
                }
                configure(s, Pending::Hub, input);
            })
            .build(&k);
        let mut children = vec![toggle_row(HUB_DESCRIPTION, hub, t)];
        children.extend(hub_status(state, pending == Some(Pending::Hub) || (busy && pending != Some(Pending::Agent))).map(|s| status_line(s, t)));
        body = body.child(section("Enable the device hub", children, t));
    }
    if setup.step == 1 || (setup.step == 0 && on && local_platforms_unavailable(state)) {
        let checking = pending == Some(Pending::Check);
        let check = kit::Button::new(if checking { "Checking\u{2026}" } else { "Check again" }).variant("outline").size("compact").disabled(!on || busy || applying).on_press(|s: &mut App| {
            if let Some(id) = request(s, "device.list", json!({})) {
                s.ui.panel.device.setup.pending = Some((Pending::Check, id));
            }
        });
        let mut children = vec![platform_card("iOS", platform_status(state, "ios"), t), platform_card("Android", platform_status(state, "android"), t)];
        let diagnostics: Vec<El> = hosts(state)
            .filter_map(|h| {
                let status = &state["hostStatuses"][data::s(h, "id")];
                let detail = status["detail"].as_str().filter(|_| status["status"] == "ready")?;
                Some(muted(format!("{}: {detail}", data::s(h, "label")), t))
            })
            .collect();
        if !diagnostics.is_empty() {
            children.push(col().role("status").gap(4.).children(diagnostics));
        }
        children.push(muted("You can use either platform. Fixing a missing platform does not block the other one.", t));
        children.push(row().child(check.build(t)));
        body = body.child(section("Check simulator support", children, t));
    }
    if setup.step == 2 {
        let agent_on = state["agentAccessEnabled"] == true;
        let agent = kit::Switch::new(agent_on)
            .label("Allow agents to control devices")
            .hide_label()
            .disabled(!allowed || !on || busy || applying)
            .on_toggle(move |s: &mut App| configure(s, Pending::Agent, json!({"agentAccessEnabled": !agent_on})))
            .build(&k);
        let mut children = vec![toggle_row(AGENT_DESCRIPTION, agent, t)];
        children.extend(agent_status(state, pending == Some(Pending::Agent)).map(|s| status_line(s, t)));
        children.push(muted("Leave this off to keep manual device controls without giving agents access.", t));
        body = body.child(section("Allow agent control", children, t));
    }
    if state["hostStatus"] == "failed"
        && let Some(detail) = state["hostStatusDetail"].as_str()
    {
        body = body.child(text(detail.to_owned()).font(theme::TEXT_XS).color(t.c.destructive_foreground).wrap().role("alert"));
    }

    let step = setup.step;
    let proceed = can_proceed(state);
    let back = if step == 0 {
        kit::Button::new("Cancel").variant("outline").on_press(cancel).build(t)
    } else {
        kit::Button::new("Back").variant("outline").disabled(busy || applying).on_press(move |s: &mut App| go(s, step - 1)).build(t)
    };
    let next = if step < STEPS.len() - 1 {
        kit::Button::new("Continue").disabled(!proceed || applying).on_press(move |s: &mut App| go(s, step + 1)).build(t)
    } else {
        let saving = pending == Some(Pending::Complete);
        kit::Button::new(if saving { "Saving\u{2026}" } else { "Done" }).disabled(!allowed || !proceed || applying).on_press(|s: &mut App| configure(s, Pending::Complete, json!({"onboardingCompleted": true}))).build(t)
    };
    // The settings page holds these toggles too, and everything past them.
    let settings = kit::Button::new("Open device settings").variant("ghost").on_press(|s: &mut App| s.navigate(crate::Route::Settings("devices".into()))).build(t);
    let footer = row().w_full().gap(8.).center_y().child(settings).child(el().grow(1.)).child(back).child(next);
    let header = col()
        .w_full()
        .gap(12.)
        .child(col().gap(4.).child(text("Set up devices").font(theme::weight(theme::TEXT_BASE, theme::SEMIBOLD)).color(t.c.foreground)).child(text("Review what runs on this environment before using simulators and emulators.").font(theme::TEXT_SM).color(t.c.muted_foreground).wrap()))
        .child(steps(setup, state, t));
    let card = col().key("device-setup").role("region").label("Set up devices").w_full().max_w(512.).gap(20.).child(header).child(body).child(footer);
    col().grow(1.).min_h(0.).items_center().px(20.).py(24.).scroll(rune::ScrollSpec { stick_bottom: false }).child(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, kind: &str, platforms: Value) -> Value {
        json!({"id": id, "label": id, "kind": kind, "platforms": platforms})
    }

    #[test]
    fn readiness_counts_a_ready_remote_host_and_waits_while_any_hub_starts() {
        assert_eq!(readiness(&json!({"hostStatus": "ready", "hostStatuses": {}})), (true, false));
        assert_eq!(readiness(&json!({"hostStatus": "idle", "hostStatuses": {"mini": {"status": "ready"}}})), (true, false));
        assert_eq!(readiness(&json!({"hostStatus": "idle", "hostStatuses": {"mini": {"status": "installing"}}})), (false, true));
        assert_eq!(readiness(&json!({"hostStatus": "starting", "hostStatuses": {}})), (false, true));
        assert_eq!(readiness(&json!({"hostStatus": "failed", "hostStatuses": {}})), (false, false));
    }

    #[test]
    fn each_platform_says_what_it_needs_as_web_does() {
        let mac = host("mac", "local", json!([{"platform": "ios", "available": true}, {"platform": "android", "available": false, "reason": "adb is not on PATH."}]));
        let state = json!({"hostStatus": "ready", "hostStatuses": {}, "hosts": [mac], "devices": []});
        assert_eq!(platform_status(&state, "ios"), (false, "Xcode is installed, but no iOS Simulator is available. Install a runtime in Xcode Settings \u{2192} Components.".into()));
        assert_eq!(platform_status(&state, "android"), (false, "adb is not on PATH.".into()));
        let state = json!({"hostStatus": "ready", "hostStatuses": {}, "hosts": [mac], "devices": [{"platform": "ios"}]});
        assert_eq!(platform_status(&state, "ios"), (true, "Xcode and iOS Simulator are available.".into()));

        let remote = json!({"hostStatus": "disabled", "hostStatuses": {"box": {"status": "ready"}}, "hosts": [host("box", "ssh", json!([{"platform": "android", "available": true}]))], "devices": [{"platform": "android"}]});
        assert_eq!(platform_status(&remote, "android"), (true, "The Android SDK and Emulator are available on box.".into()));
        assert_eq!(platform_status(&remote, "ios"), (false, "iOS support was not detected.".into()));
        let eas = json!({"hostStatuses": {}, "hosts": [host("EAS", "eas", json!([{"platform": "ios", "available": true}]))], "devices": [{"platform": "ios"}]});
        assert_eq!(platform_status(&eas, "ios"), (true, "EAS starts iOS Simulators in the cloud with EAS Simulator.".into()));
        let uncertain = json!({"hostStatuses": {"mac": {"status": "ready", "androidDiscoveryIncomplete": true}}, "hosts": [], "devices": []});
        assert_eq!(platform_status(&uncertain, "android").0, false);
    }

    #[test]
    fn the_steps_move_forward_only_once_the_hub_can_serve_devices() {
        let mut setup = Setup::default();
        let starting = json!({"hostStatus": "starting", "hostStatuses": {}, "hosts": [host("mac", "local", json!([{"platform": "ios", "available": true}]))]});
        assert!(!setup.go(1, &starting), "Continue waits for the hub");
        let ready = json!({"hostStatus": "ready", "hostStatuses": {}, "hosts": []});
        assert!(!setup.go(2, &ready), "no skipping ahead");
        assert!(setup.go(1, &ready) && setup.go(2, &ready));
        assert!(!setup.go(3, &ready), "Agent access is the last step");
        setup.pending = Some((Pending::Agent, 7));
        assert!(!setup.go(0, &ready), "nothing moves while a change applies");
        setup.pending = None;
        assert!(setup.go(0, &ready), "a passed step opens again");

        let mut setup = Setup::default();
        let remote_only = json!({"hostStatus": "idle", "hostStatuses": {}, "hosts": [host("mac", "local", json!([{"platform": "ios", "available": false}]))]});
        assert!(setup.go(1, &remote_only), "a machine that can't run simulators can still go on to remote hosts");
        let disabled = json!({"hostStatus": "disabled", "hostStatuses": {"box": {"status": "ready"}}, "hosts": []});
        assert!(!Setup::default().go(1, &disabled), "the hub has to be on");
    }
}
