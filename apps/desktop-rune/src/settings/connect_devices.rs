//! T3 Connect device approval: web `ConnectDeviceApprovalSettings` (Sharing & access),
//! `RevokeConnectDeviceDialog`, and the root `ConnectDeviceApprovalCoordinator` that asks whoever
//! can approve about devices waiting on any connected environment.

use super::access::REVOKE_LINK;
use super::connections::reason;
use crate::kit;
use crate::shell::toast::{self as stack, Kind};
use crate::theme::{self, T};
use crate::{App, Route, env};
use rune::{El, Tx, col, row, text};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::rc::Rc;

pub const ACCESS: &str = "subscribeAuthAccess";
const APPROVE: &str = "/api/auth/connect-devices/approve";
const REVOKE: &str = "/api/auth/connect-devices/revoke";
const NO_PERMISSION: &str = "Your session does not have permission to manage access.";

#[derive(Default)]
pub struct Ui {
    /// The request or device a settings button is acting on (web `busyId`).
    busy: Option<String>,
    pending: Vec<Pending>,
    confirm: Option<Confirm>,
    /// Coordinator request toasts by environment and pairing link: the toast and what it shows.
    asked: HashMap<(String, String), (u64, String)>,
    /// The new-device toast per environment and the devices it names.
    announced: HashMap<String, (u64, String)>,
    /// Web's `t3code:connect-devices-seen-through` watermark per environment, loaded on first use.
    seen: Option<HashMap<String, i64>>,
    /// Scenes: an access snapshot standing in for the server's.
    pub(super) scene: Option<Value>,
}

struct Pending {
    env: String,
    reply: u64,
    /// The row it disables while in flight.
    row: Option<String>,
    failure: &'static str,
    /// A coordinator request whose toast comes back when this fails.
    retry: Option<String>,
    /// A revoke waiting on `requireConnectDeviceApproval` to save first.
    then_revoke: Option<String>,
}

/// Web `ConnectDeviceRevokeRequest` for one device.
struct Confirm {
    env: String,
    title: String,
    thumbprint: String,
    require: bool,
    busy: bool,
}

/// Web `describeConnectDeviceClient`: what a device says about itself, deduplicated. It can say
/// anything, so the code is what to trust.
pub(super) fn describe(entry: &Value) -> String {
    let client = &entry["client"];
    let mut bits: Vec<&str> = vec![];
    for field in ["label", "os", "browser", "ipAddress"] {
        if let Some(bit) = client[field].as_str().filter(|b| !b.is_empty())
            && !bits.contains(&bit)
        {
            bits.push(bit);
        }
    }
    if bits.is_empty() { "Unknown device".to_owned() } else { bits.join(" · ") }
}

/// Web `connectDeviceName`.
pub(super) fn name(entry: &Value) -> String {
    let client = &entry["client"];
    ["label", "os", "browser"].iter().find_map(|f| client[f].as_str()).unwrap_or("this device").to_owned()
}

/// Pairing links that are T3 Connect devices waiting for approval, not shareable links.
pub(super) fn is_request(link: &Value) -> bool {
    link["connectDeviceRequest"].is_object()
}

/// Client-runtime `unseenConnectDevices`: devices first approved after `seen_through`, and the new
/// watermark. A client that never looked starts from the newest, so it announces nothing.
fn unseen(approved_at: &[i64], seen_through: Option<i64>) -> (usize, i64) {
    let newest = approved_at.iter().copied().fold(0, i64::max);
    match seen_through {
        None => (0, newest),
        Some(seen) => (approved_at.iter().filter(|at| **at > seen).count(), seen.max(newest)),
    }
}

fn snapshot<'a>(s: &'a App) -> Option<&'a Value> {
    super::resource(s, ACCESS, json!({})).or(s.ui.settings.connect_devices.scene.as_ref())
}

fn approval_off(s: &App, key: &str) -> bool {
    config_of(s, key).is_some_and(|c| c["settings"]["requireConnectDeviceApproval"] == false)
}

fn config_of<'a>(s: &'a App, key: &str) -> Option<&'a Value> {
    env::source(s, key)?.state().config.as_ref()
}

fn send(s: &mut App, key: &str, path: &str, payload: Value, row: Option<String>, failure: &'static str, retry: Option<String>) {
    let Some(reply) = env::net_of(s, key).map(|net| net.http_request("POST", path, payload)) else { return };
    let ui = &mut s.ui.settings.connect_devices;
    if row.is_some() {
        ui.busy = row.clone();
    }
    ui.pending.push(Pending { env: key.to_owned(), reply, row, failure, retry, then_revoke: None });
}

fn approve(s: &mut App, key: &str, id: &str, retry: bool) {
    let row = (!retry).then(|| id.to_owned());
    send(s, key, APPROVE, json!({"pairingLinkId": id}), row, "Could not approve the device", retry.then(|| id.to_owned()));
}

fn deny(s: &mut App, key: &str, id: &str, retry: bool) {
    let row = (!retry).then(|| id.to_owned());
    send(s, key, REVOKE_LINK, json!({"id": id}), row, "Could not deny the device", retry.then(|| id.to_owned()));
}

fn revoke(s: &mut App, key: &str, thumbprint: &str) {
    send(s, key, REVOKE, json!({"proofKeyThumbprint": thumbprint}), Some(thumbprint.to_owned()), "Could not revoke the device", None);
}

/// Web `requestConnectRevoke`: with approval off a revoked device signs straight back in, so
/// first offer to turn approval on. Older servers have no such setting and revoke at once.
fn request_revoke(s: &mut App, key: &str, device: &Value) {
    let thumbprint = device["proofKeyThumbprint"].as_str().unwrap_or_default().to_owned();
    if approval_off(s, key) && super::permissions::can_on(s, key, "access:write") {
        s.ui.settings.connect_devices.confirm = Some(Confirm { env: key.to_owned(), title: format!("Revoke {}?", name(device)), thumbprint, require: true, busy: false });
    } else {
        revoke(s, key, &thumbprint);
    }
}

fn confirm_revoke(s: &mut App) {
    let Some(confirm) = s.ui.settings.connect_devices.confirm.as_mut().filter(|c| !c.busy) else { return };
    let (key, thumbprint, require) = (confirm.env.clone(), confirm.thumbprint.clone(), confirm.require);
    if !require {
        s.ui.settings.connect_devices.confirm = None;
        return revoke(s, &key, &thumbprint);
    }
    confirm.busy = true;
    let Some(reply) = env::net_of(s, &key).map(|net| net.request("server.updateSettings", json!({"patch": {"requireConnectDeviceApproval": true}}))) else {
        s.ui.settings.connect_devices.confirm = None;
        return;
    };
    s.ui.settings.connect_devices.pending.push(Pending {
        env: key,
        reply,
        row: None,
        failure: "Could not require approval",
        retry: None,
        then_revoke: Some(thumbprint),
    });
}

pub(super) fn escape(s: &mut App) -> bool {
    let ui = &mut s.ui.settings.connect_devices;
    if ui.confirm.as_ref().is_some_and(|c| !c.busy) {
        ui.confirm = None;
        return true;
    }
    false
}

/// Replies to approve, deny and revoke, wherever they were pressed.
fn answer(s: &mut App) -> bool {
    if s.ui.settings.connect_devices.pending.is_empty() {
        return false;
    }
    let mut changed = false;
    let pending = std::mem::take(&mut s.ui.settings.connect_devices.pending);
    let mut waiting = vec![];
    for p in pending {
        // `env::drain` hands a parked environment's replies to `App::src`.
        let reply = s.src.net().and_then(|net| net.take_reply(p.reply)).or_else(|| env::net_of(s, &p.env).and_then(|net| net.take_reply(p.reply)));
        let Some(reply) = reply else {
            waiting.push(p);
            continue;
        };
        changed = true;
        let ui = &mut s.ui.settings.connect_devices;
        if p.row.is_some() && ui.busy == p.row {
            ui.busy = None;
        }
        if let Some(thumbprint) = &p.then_revoke {
            ui.confirm = None;
            if reply.is_ok() {
                revoke(s, &p.env, thumbprint);
                continue;
            }
        }
        if let Err(error) = reply {
            if let Some(id) = &p.retry {
                s.ui.settings.connect_devices.asked.remove(&(p.env.clone(), id.clone()));
            }
            let message = reason(&error);
            crate::shell::palette::toast_error(s, p.failure, Some(&message));
        }
    }
    s.ui.settings.connect_devices.pending.extend(waiting);
    changed
}

/// Web `ConnectDeviceApprovalCoordinator`: on every connected environment this session may
/// approve on, a toast per waiting device when approval is required, else one telling about
/// devices that signed in without it.
pub fn poll(s: &mut App) -> bool {
    let mut changed = answer(s);
    let now = crate::data::now_ms();
    let keys = env::keys(s);
    let mut live: Vec<String> = vec![];
    for key in &keys {
        let connected = env::source(s, key).is_some_and(|src| matches!(src.state().conn, s5_net::Conn::Open) && src.state().config.is_some());
        if !connected || !super::permissions::can_on(s, key, "access:write") {
            continue;
        }
        live.push(key.clone());
        let required = config_of(s, key).is_some_and(|c| c["settings"]["requireConnectDeviceApproval"] == true);
        let Some(net) = env::net_of(s, key) else { continue };
        if !net.watching(ACCESS, json!({})) {
            net.watch_resource(ACCESS, json!({}));
        }
        let Some(access) = net.resource(ACCESS, json!({})).filter(|v| v["type"] == "snapshot") else { continue };
        let requests: Vec<(String, String, String, i64)> = access["payload"]["pairingLinks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|link| is_request(link))
            .filter_map(|link| {
                let request = &link["connectDeviceRequest"];
                let remaining = crate::data::ts(link, "expiresAt")? - now;
                (remaining > 0).then(|| (link["id"].as_str().unwrap_or_default().to_owned(), request["verificationCode"].as_str().unwrap_or_default().to_owned(), describe(request), remaining))
            })
            .collect();
        // Older servers omit the list.
        let devices: Option<Vec<(i64, String, String)>> = access["payload"]["connectDevices"].as_array().map(|devices| {
            devices
                .iter()
                .map(|d| (crate::data::ts(d, "approvedAt").unwrap_or(0), d["proofKeyThumbprint"].as_str().unwrap_or_default().to_owned(), describe(d)))
                .collect()
        });
        let asking: &[(String, String, String, i64)] = if required { &requests } else { &[] };
        changed |= ask(s, key, asking);
        if let Some(devices) = devices {
            changed |= announce(s, key, &devices, !required);
        }
    }
    // Environments that went away, or stopped granting approval, take their toasts with them.
    let gone: Vec<(String, String)> = s.ui.settings.connect_devices.asked.keys().filter(|(k, _)| !live.contains(k)).cloned().collect();
    for entry in gone {
        if let Some((toast, _)) = s.ui.settings.connect_devices.asked.remove(&entry) {
            stack::close(s, toast);
            changed = true;
        }
    }
    let gone: Vec<String> = s.ui.settings.connect_devices.announced.keys().filter(|k| !live.contains(k)).cloned().collect();
    for key in gone {
        if let Some((toast, _)) = s.ui.settings.connect_devices.announced.remove(&key) {
            stack::close(s, toast);
            changed = true;
        }
    }
    changed
}

fn review(s: &mut App, key: &str) {
    s.navigate(Route::Settings("access".into()));
    super::scope::select(s, None, Some(key.to_owned()));
}

/// Web `ConnectDeviceRequestToasts`: one toast per live request, ending itself when it expires.
fn ask(s: &mut App, key: &str, requests: &[(String, String, String, i64)]) -> bool {
    let mut changed = false;
    let stale: Vec<(String, String)> = s.ui.settings.connect_devices.asked.keys().filter(|(k, id)| k == key && !requests.iter().any(|r| &r.0 == id)).cloned().collect();
    for entry in stale {
        if let Some((toast, _)) = s.ui.settings.connect_devices.asked.remove(&entry) {
            stack::close(s, toast);
            changed = true;
        }
    }
    let label = env::label(s, key);
    for (id, code, device, remaining) in requests {
        let rendered = format!("{code}:{device}");
        let slot = (key.to_owned(), id.clone());
        let tracked = s.ui.settings.connect_devices.asked.get(&slot).map(|(toast, _)| *toast);
        if s.ui.settings.connect_devices.asked.get(&slot).is_some_and(|(_, r)| *r == rendered) {
            continue;
        }
        let description = format!("{device}. Approve only if it shows code {code}.");
        let mut toast = stack::Toast::new(format!("A device wants to connect to {label}"), Some(&description), Kind::Info);
        toast.hide_copy = true;
        let closer = |slot: (String, String)| {
            move |s: &mut App| {
                if let Some((toast, _)) = s.ui.settings.connect_devices.asked.get(&slot) {
                    stack::close(s, *toast);
                }
            }
        };
        let (approve_slot, deny_slot, review_key) = (slot.clone(), slot.clone(), key.to_owned());
        let close_approve = closer(slot.clone());
        let close_deny = closer(slot.clone());
        let review_action: stack::Action = ("Review".into(), false, Rc::new(move |s: &mut App, _: &mut Tx| review(s, &review_key)));
        let deny_action: stack::Action = (
            "Deny".into(),
            false,
            Rc::new(move |s: &mut App, _: &mut Tx| {
                close_deny(s);
                deny(s, &deny_slot.0, &deny_slot.1, true);
            }),
        );
        let approve_action: stack::Action = (
            "Approve".into(),
            true,
            Rc::new(move |s: &mut App, _: &mut Tx| {
                close_approve(s);
                approve(s, &approve_slot.0, &approve_slot.1, true);
            }),
        );
        toast.actions = vec![review_action, deny_action, approve_action];
        let toast_id = match tracked {
            Some(existing) => {
                stack::update(s, existing, toast, Some(*remaining));
                existing
            }
            None => stack::add(s, toast, Some(*remaining)),
        };
        s.ui.settings.connect_devices.asked.insert(slot, (toast_id, rendered));
        changed = true;
    }
    changed
}

fn seen_path() -> std::path::PathBuf {
    super::client::sibling_path("connect-devices-seen-through.json")
}

fn seen_through(s: &mut App, key: &str) -> Option<i64> {
    let ui = &mut s.ui.settings.connect_devices;
    let seen = ui.seen.get_or_insert_with(|| {
        if rune::is_headless() || cfg!(test) {
            return HashMap::new();
        }
        std::fs::read_to_string(seen_path()).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
    });
    seen.get(key).copied()
}

fn mark_seen(s: &mut App, key: &str, newest: i64) {
    let seen = s.ui.settings.connect_devices.seen.get_or_insert_with(HashMap::new);
    let at = seen.entry(key.to_owned()).or_insert(0);
    *at = (*at).max(newest);
    if rune::is_headless() || cfg!(test) {
        return;
    }
    let path = seen_path();
    let _ = path.parent().map(std::fs::create_dir_all);
    if let Ok(raw) = serde_json::to_string(seen) {
        let _ = std::fs::write(path, raw);
    }
}

/// Web `NewConnectDeviceToast`: devices approved by hand are already known, so only hosts that
/// skip approval announce new ones.
fn announce(s: &mut App, key: &str, devices: &[(i64, String, String)], announcing: bool) -> bool {
    let seen = seen_through(s, key);
    let approved: Vec<i64> = devices.iter().map(|d| d.0).collect();
    let (count, newest) = unseen(&approved, seen);
    if !announcing || count == 0 {
        let mut changed = false;
        if let Some((toast, _)) = s.ui.settings.connect_devices.announced.remove(key) {
            stack::close(s, toast);
            changed = true;
        }
        if seen != Some(newest) {
            mark_seen(s, key, newest);
        }
        return changed;
    }
    let fresh: Vec<&(i64, String, String)> = devices.iter().filter(|d| seen.is_some_and(|at| d.0 > at)).collect();
    let rendered = fresh.iter().map(|d| d.1.as_str()).collect::<Vec<_>>().join(",");
    if s.ui.settings.connect_devices.announced.get(key).is_some_and(|(_, r)| *r == rendered) {
        return false;
    }
    let label = env::label(s, key);
    let description = match fresh.as_slice() {
        [only] => format!("{} connected through T3 Connect. Not you? Review it.", only.2),
        _ => format!("{} devices connected through T3 Connect. Not you? Review them.", fresh.len()),
    };
    let mut toast = stack::Toast::new(format!("New device signed in to {label}"), Some(&description), Kind::Warning);
    toast.hide_copy = true;
    let (review_key, close_key, shown) = (key.to_owned(), key.to_owned(), rendered.clone());
    let review_action: stack::Action = (
        "Review".into(),
        true,
        Rc::new(move |s: &mut App, _: &mut Tx| {
            mark_seen(s, &review_key, newest);
            if let Some((toast, _)) = s.ui.settings.connect_devices.announced.remove(&review_key) {
                stack::close(s, toast);
            }
            review(s, &review_key);
        }),
    );
    toast.actions = vec![review_action];
    let on_close: Rc<dyn Fn(&mut App)> = Rc::new(move |s: &mut App| {
        mark_seen(s, &close_key, newest);
        // A dismissed toast is gone, so the next unseen device needs a new one.
        if s.ui.settings.connect_devices.announced.get(&close_key).is_some_and(|(_, r)| *r == shown) {
            s.ui.settings.connect_devices.announced.remove(&close_key);
        }
    });
    toast.on_close = Some(on_close);
    let toast_id = match s.ui.settings.connect_devices.announced.get(key).map(|(id, _)| *id) {
        Some(existing) => {
            stack::update(s, existing, toast, None);
            existing
        }
        None => stack::add(s, toast, None),
    };
    s.ui.settings.connect_devices.announced.insert(key.to_owned(), (toast_id, rendered));
    true
}

fn item(title: El, description: El, actions: Vec<El>) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(col().grow(1.0).min_w(0.0).gap(4.0).child(title).child(description))
        .child(row().gap(8.0).center_y().children(actions))
}

/// Web `ConnectDeviceApprovalSettings` for the environment on screen: devices waiting for
/// approval, then the ones it trusts. Nothing on older servers, or with neither.
pub(super) fn section(s: &App, t: &T) -> Option<El> {
    if !super::permissions::can(s, "access:read") {
        return None;
    }
    let snapshot = snapshot(s)?;
    let devices = snapshot["payload"]["connectDevices"].as_array()?;
    let now = s.now_ms;
    let requests: Vec<&Value> = snapshot["payload"]["pairingLinks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|link| is_request(link) && crate::data::ts(link, "expiresAt").is_none_or(|at| at > now))
        .collect();
    if requests.is_empty() && devices.is_empty() {
        return None;
    }
    let key = s.ui.env.active.clone();
    let can_write = super::permissions::can(s, "access:write");
    let busy = s.ui.settings.connect_devices.busy.as_deref();
    let gate = |id: &str, control: El| {
        if can_write { control } else { super::permissions::inert(&format!("connect-device-{id}"), control, NO_PERMISSION.to_owned()) }
    };
    let mut rows = vec![];
    for link in requests {
        let id = link["id"].as_str().unwrap_or_default().to_owned();
        let request = &link["connectDeviceRequest"];
        let code = request["verificationCode"].as_str().unwrap_or_default();
        let working = busy == Some(id.as_str());
        let (deny_key, deny_id, approve_key, approve_id) = (key.clone(), id.clone(), key.clone(), id.clone());
        let deny_button = kit::Button::new("Deny")
            .variant("destructive-outline")
            .size("xs")
            .disabled(!can_write || working)
            .on_press(move |s: &mut App| deny(s, &deny_key, &deny_id, false))
            .build(t);
        let approve_button = kit::Button::new(if working { "Saving…" } else { "Approve" })
            .size("xs")
            .disabled(!can_write || working)
            .on_press(move |s: &mut App| approve(s, &approve_key, &approve_id, false))
            .build(t);
        rows.push(
            item(
                row()
                    .gap(4.0)
                    .child(text("Waiting for approval ·").font(theme::SM_MEDIUM).color(t.c.foreground))
                    .child(text(code.to_owned()).font(theme::mono(theme::SM_MEDIUM)).color(t.c.foreground)),
                text(format!("{}. Approve only if the device in front of you shows this code.", describe(request)))
                    .font(theme::TEXT_XS)
                    .color(t.c.muted_foreground)
                    .wrap(),
                vec![gate(&format!("deny-{id}"), deny_button), gate(&format!("approve-{id}"), approve_button)],
            )
            .key(format!("connect-request-{id}")),
        );
    }
    let hour12 = crate::chat::timeline::actions::hour12(s);
    for device in devices {
        let thumbprint = device["proofKeyThumbprint"].as_str().unwrap_or_default().to_owned();
        let working = busy == Some(thumbprint.as_str());
        let since = device["approvedAt"].as_str().map(|at| access_timestamp(at, hour12)).unwrap_or_default();
        let (revoke_key, target) = (key.clone(), device.clone());
        let revoke_button = kit::Button::new(if working { "Revoking…" } else { "Revoke" })
            .variant("destructive-outline")
            .size("xs")
            .disabled(!can_write || working)
            .on_press(move |s: &mut App| request_revoke(s, &revoke_key, &target))
            .build(t);
        rows.push(
            item(
                text(describe(device)).font(theme::SM_MEDIUM).color(t.c.foreground).wrap(),
                row()
                    .gap(4.0)
                    .child(text(device["verificationCode"].as_str().unwrap_or_default().to_owned()).font(theme::mono(theme::TEXT_XS)).color(t.c.muted_foreground))
                    .child(text(format!("· Trusted since {since}")).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap().shrink().min_w(0.0)),
                vec![gate(&format!("revoke-{thumbprint}"), revoke_button)],
            )
            .key(format!("connect-device-{thumbprint}")),
        );
    }
    Some(super::controls::section("T3 Connect devices", rows, t).key(super::title_key("T3 Connect devices")))
}

/// Web `formatAccessTimestamp`: the date and time in this machine's zone, else the raw value.
fn access_timestamp(iso: &str, hour12: bool) -> String {
    let full = crate::chat::timeline::actions::full_timestamp(iso, crate::data::Zone::Local, hour12);
    if full.is_empty() { iso.to_owned() } else { full }
}

/// Web `RevokeConnectDeviceDialog`.
pub(super) fn overlays(s: &App, t: &T, layers: &mut Vec<El>) {
    let Some(confirm) = &s.ui.settings.connect_devices.confirm else { return };
    let (require, busy) = (confirm.require, confirm.busy);
    let close = |s: &mut App| {
        if s.ui.settings.connect_devices.confirm.as_ref().is_some_and(|c| !c.busy) {
            s.ui.settings.connect_devices.confirm = None;
        }
    };
    let toggle = move |s: &mut App| {
        if let Some(c) = s.ui.settings.connect_devices.confirm.as_mut().filter(|c| !c.busy) {
            c.require = !c.require;
        }
    };
    let option = row()
        .w_full()
        .gap(12.0)
        .items_start()
        .cursor(rune::Cursor::Pointer)
        .child(kit::Checkbox::new(require).hide_label().label("Require approval for new devices").disabled(busy).build(&kit::theme(t)).mt(2.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text("Require approval for new devices").font(theme::SM_MEDIUM).color(t.c.foreground))
                .child(text("The device has to be approved here before it can connect again.").font(theme::TEXT_XS).color(t.c.muted_foreground).wrap()),
        )
        .on_press(toggle);
    let buttons = row()
        .w_full()
        .gap(8.0)
        .child(rune::spacer())
        .child(kit::Button::new("Cancel").variant("outline").disabled(busy).on_press(close).build(t))
        .child(kit::Button::new(if busy { "Revoking…" } else { "Revoke" }).variant("destructive").disabled(busy).on_press(confirm_revoke).build(t));
    kit::Dialog::new("revoke-connect-device", confirm.title.clone())
        .open(true)
        .alert()
        .description("Approval for new devices is off, so a revoked device signed in to your T3 Connect account can connect again on its own.")
        .on_close(close)
        .child(col().w_full().gap(16.0).child(option).child(buttons))
        .build(t, layers);
}

/// Scene: one device waiting for approval and one already trusted.
pub(super) fn scene(s: &mut App, revoke_dialog: bool) {
    let iso = super::tasks::draft::iso;
    let (expires, approved) = (iso(s.now_ms + 5 * 60_000), iso(s.now_ms - 3 * 86_400_000));
    s.ui.settings.connect_devices.scene = Some(json!({"type": "snapshot", "payload": {
        "pairingLinks": [{"id": "req-1", "label": "T3 Connect", "createdAt": iso(s.now_ms), "expiresAt": expires, "scopes": [],
            "connectDeviceRequest": {"verificationCode": "482-913", "client": {"label": "Pixel 9", "os": "Android", "ipAddress": "203.0.113.7"}}}],
        "clientSessions": [],
        "connectDevices": [{"proofKeyThumbprint": "thumb-1", "verificationCode": "105-662", "approvedAt": approved, "client": {"label": "Work laptop", "os": "macOS", "browser": "Safari"}}],
    }}));
    if revoke_dialog {
        let key = s.ui.env.active.clone();
        s.ui.settings.connect_devices.confirm = Some(Confirm { env: key, title: "Revoke Work laptop?".into(), thumbprint: "thumb-1".into(), require: true, busy: false });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_describe_themselves_like_web_describe_connect_device_client() {
        assert_eq!(describe(&json!({"client": {"label": "Pixel", "os": "Android", "browser": "Android", "ipAddress": "1.2.3.4"}})), "Pixel · Android · 1.2.3.4");
        assert_eq!(describe(&json!({"client": {"label": ""}})), "Unknown device");
        assert_eq!(describe(&json!({})), "Unknown device");
        assert_eq!(name(&json!({"client": {"os": "iOS", "browser": "Safari"}})), "iOS");
        assert_eq!(name(&json!({})), "this device");
    }

    #[test]
    fn unseen_devices_follow_the_watermark_like_client_runtime() {
        assert_eq!(unseen(&[10, 20], None), (0, 20), "a client that never looked announces nothing");
        assert_eq!(unseen(&[10, 20, 30], Some(15)), (2, 30));
        assert_eq!(unseen(&[10], Some(50)), (0, 50), "the watermark never moves back");
        assert_eq!(unseen(&[], Some(5)), (0, 5));
    }

    #[test]
    fn only_links_carrying_a_device_request_wait_for_approval() {
        assert!(is_request(&json!({"id": "a", "connectDeviceRequest": {"verificationCode": "1"}})));
        assert!(!is_request(&json!({"id": "b"})));
    }
}
