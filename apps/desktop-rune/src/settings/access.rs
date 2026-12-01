//! Web Settings › Sharing & access (`ConnectionsSettings` view "access").

use super::connections::{dot, machine_icon, machine_kind, reason, take, KINDS};
use super::{controls as c, http, update};
use crate::kit::{self, Menu, MenuEntry, MenuItem, Placement};
use crate::theme::{self, AlphaMul, T};
use crate::{App, icons};
use rune::{El, TextEdit, col, el, icon, row, text};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Web `AUTH_SCOPE_OPTIONS`: scope, title, description.
const SCOPES: [(&str, &str, &str); 16] = [
    ("orchestration:read", "View environment", "Read threads, status, checkpoints, and configuration."),
    ("orchestration:operate", "Operate tasks", "Start, update, and stop tasks."),
    ("settings:write", "Change environment settings", "Edit environment preferences and keybindings."),
    ("providers:manage", "Manage providers", "Configure, install, sign in to, and update providers and usage sources."),
    ("environment:maintain", "Maintain environment", "Update the server and control environment processes."),
    ("preview:operate", "Control previews", "Open browser previews and host browser automation."),
    ("diagnostics:read", "View diagnostics and usage", "Read process diagnostics, resource history, and usage totals."),
    ("terminal:read", "View terminals", "Read existing terminal output and status."),
    ("terminal:operate", "Use terminals", "Create terminals and send input to running shells."),
    ("source-control:write", "Change source control", "Commit, push, manage branches and repositories, and change pull requests."),
    ("filesystem:read", "Read files", "Browse host files, search workspaces, and inspect local changes."),
    ("filesystem:write", "Write files", "Edit workspace files and save plans to disk."),
    ("access:read", "View access", "Inspect pairing links and authorized clients."),
    ("access:write", "Manage access", "Issue and revoke credentials for other clients."),
    ("relay:read", "View relay", "Inspect managed relay connectivity."),
    ("relay:write", "Manage relay", "Change managed tunnel connectivity."),
];
const READ_ONLY: [&str; 4] = ["orchestration:read", "filesystem:read", "diagnostics:read", "terminal:read"];
/// `AuthStandardClientScopes` grants every scope.
const STANDARD: [&str; 16] = [
    "orchestration:read",
    "orchestration:operate",
    "settings:write",
    "providers:manage",
    "environment:maintain",
    "preview:operate",
    "diagnostics:read",
    "terminal:read",
    "terminal:operate",
    "source-control:write",
    "filesystem:read",
    "filesystem:write",
    "relay:read",
    "access:read",
    "access:write",
    "relay:write",
];

#[derive(Default)]
pub struct State {
    menu: bool,
    icon_menu: bool,
    permissions: bool,
    clients_open: bool,
    create: bool,
    label: TextEdit,
    scopes: Vec<&'static str>,
    creating: Option<u64>,
    create_error: Option<String>,
    revoking: Option<u64>,
    /// The client session or pairing link a Revoke was pressed on, while its request is pending.
    revoking_client: Option<String>,
    revoking_link: Option<String>,
    /// Credentials for links this window created; the server never returns them again.
    credentials: HashMap<String, String>,
    newest: Option<String>,
    /// The pairing link whose share panel is open, and the endpoint its QR code uses.
    share: Option<String>,
    share_endpoint: Option<String>,
    /// Scenes: an access snapshot standing in for the server's.
    scene: Option<Value>,
}

pub(super) fn poll(s: &mut App) -> bool {
    if !matches!(&s.route, crate::Route::Settings(p) if p == "access") {
        return false;
    }
    let mut changed = false;
    let state = &s.ui.settings.connections.access;
    let (creating, revoking) = (state.creating, state.revoking);
    if let Some(reply) = take(s, creating) {
        let state = &mut s.ui.settings.connections.access;
        state.creating = None;
        match reply {
            Ok(created) => {
                if let (Some(id), Some(credential)) = (created["id"].as_str(), created["credential"].as_str()) {
                    state.credentials.insert(id.to_owned(), credential.to_owned());
                    state.newest = Some(id.to_owned());
                    // Web `defaultShareOpen`: the link just made opens ready to share.
                    state.share = Some(id.to_owned());
                }
                state.create = false;
                state.label.clear();
                state.create_error = None;
            }
            Err(error) => state.create_error = Some(reason(&error)),
        }
        changed = true;
    }
    if let Some(reply) = take(s, revoking) {
        s.ui.settings.connections.access.revoking = None;
        match reply {
            Ok(result) => {
                let count = result["revokedCount"].as_u64().unwrap_or(0);
                let title = if count == 1 { "Revoked 1 other client".to_owned() } else { format!("Revoked {count} clients") };
                crate::shell::palette::toast(s, &title, Some("Other paired clients will need a new pairing link before reconnecting."));
            }
            Err(error) => {
                let message = reason(&error);
                crate::shell::palette::toast_error_brief(s, "Could not revoke other clients", Some(&message));
                s.ui.settings.error = Some(message);
            }
        }
        changed = true;
    }
    changed
}

pub(super) fn escape(s: &mut App) -> bool {
    if super::connect_devices::escape(s) {
        return true;
    }
    let state = &mut s.ui.settings.connections.access;
    if state.menu {
        state.menu = false;
        state.icon_menu = false;
        return true;
    }
    std::mem::take(&mut state.create)
}

pub(super) fn overlays(s: &App, t: &T, layers: &mut Vec<El>) {
    machine_menu(s, t, layers);
    create_dialog(s, t, layers);
    super::connect_devices::overlays(s, t, layers);
}

/// Web `formatExpiresInLabel`.
fn expires_in(expires_ms: i64, now_ms: i64) -> String {
    let diff = expires_ms - now_ms;
    if diff <= 0 {
        return "Expired".into();
    }
    let total = diff / 1000;
    if total < 5 {
        return "Expires in a moment".into();
    }
    if total < 60 {
        return format!("Expires in {total}s");
    }
    let parts: Vec<String> = [(total / 86_400, 'd'), (total % 86_400 / 3600, 'h'), (total % 3600 / 60, 'm'), (total % 60, 's')]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n}{unit}"))
        .collect();
    format!("Expires in {}", parts.join(" "))
}

/// Web `summarizeAuthorizedClients`.
fn summarize(clients: usize, links: usize) -> String {
    let mut summary = format!("{clients} {}", if clients == 1 { "client" } else { "clients" });
    if links > 0 {
        summary += &format!(" · {links} {}", if links == 1 { "pairing link" } else { "pairing links" });
    }
    summary
}

/// Web `togglePairingScopeSelection`: View terminals and Use terminals travel together.
fn toggle_scope(current: &[&'static str], scope: &'static str, checked: bool) -> Vec<&'static str> {
    let mut next: Vec<&'static str> = current.iter().copied().filter(|s| *s != scope).collect();
    if !checked {
        if scope == "terminal:read" {
            next.retain(|s| *s != "terminal:operate");
        }
        return next;
    }
    next.push(scope);
    if scope == "terminal:operate" && !next.contains(&"terminal:read") {
        next.push("terminal:read");
    }
    next
}

pub(crate) use super::permissions::grants;

fn delegatable(session: Option<&Result<Value, Value>>) -> Vec<&'static str> {
    match session {
        Some(Ok(session)) => SCOPES.iter().map(|(scope, ..)| *scope).filter(|scope| grants(session, scope)).collect(),
        _ => Vec::new(),
    }
}

fn selected(scopes: &[&'static str], delegatable: &[&'static str]) -> Vec<&'static str> {
    SCOPES
        .iter()
        .map(|(scope, ..)| *scope)
        .filter(|scope| scopes.contains(scope) && delegatable.contains(scope))
        .collect()
}

/// Shared `sessionPermissionsUnavailableMessage`.
fn unavailable(connected: bool, failed: bool, rejected: bool) -> &'static str {
    if !connected {
        "Connect to this environment to view this session’s permissions."
    } else if rejected {
        "This environment did not accept your session. Reconnect to try again."
    } else if failed {
        "Could not verify your permissions. Retrying automatically."
    } else {
        "Checking permissions…"
    }
}

/// Web `sortDesktopClientSessions`: this session, then connected ones, then newest.
fn sort_clients(clients: &mut [&Value]) {
    clients.sort_by(|a, b| {
        (b["current"] == true)
            .cmp(&(a["current"] == true))
            .then((b["connected"] == true).cmp(&(a["connected"] == true)))
            .then(crate::data::ts(b, "issuedAt").cmp(&crate::data::ts(a, "issuedAt")))
    });
}

/// Web `resolveEnvironmentMachineKind`, and the detected kind the icon picker clears back to.
fn kinds(s: &App) -> (&str, &str, bool) {
    let detected = s.state().config.as_ref().and_then(|c| c["environment"]["platform"]["machine"].as_str());
    let resolved = machine_kind(super::server_settings(s)["environmentIcon"].as_str(), detected);
    (resolved, detected.unwrap_or("server"), detected.is_some())
}

/// The `environmentIcon` setting for a picked kind: unset when it is what the server detects.
fn icon_setting(kind: &str, detected: &str) -> Value {
    if kind == detected { Value::Null } else { json!(kind) }
}

fn display_url(s: &App) -> Option<&str> {
    match &s.src {
        crate::data::Source::Live(net) => Some(net.base_url()),
        crate::data::Source::Fixture(_) => s.ui.desktop.server.as_ref().map(|(url, _)| url.as_str()),
    }
}

pub(super) fn view(s: &App, t: &T) -> El {
    let config = s.state().config.as_ref();
    let label = config.and_then(|c| c["environment"]["label"].as_str()).unwrap_or("This machine");
    let (kind, ..) = kinds(s);
    let header = row()
        .w_full()
        .h(28.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .child(icon(machine_icon(kind), 16.0).color(t.c.foreground))
        .child(
            text(label.to_owned())
                .font(theme::weight(theme::TEXT_BASE, theme::SEMIBOLD))
                .color(t.c.foreground)
                .truncate()
                .grow(1.0),
        )
        .child(
            row().key("access-machine-more").child(
                kit::icon_button(&icons::ELLIPSIS, "More actions for this machine")
                    .variant("ghost-muted")
                    .size("icon-xs")
                    .on_press(|s: &mut App| s.ui.settings.connections.access.menu = true)
                    .build(t),
            ),
        );
    let mut rows: Vec<El> = config.and_then(|c| managed_notice(&c["managedPolicy"], t)).into_iter().collect();
    // Web shows the version only where this session may maintain the environment.
    if super::permissions::can(s, "environment:maintain") {
        rows.push(version_row(s, t));
    }
    rows.extend(crate::desktop::exposure::rows(s, t));
    if crate::desktop::wsl::visible(s) {
        rows.extend(crate::desktop::wsl::controls::rows(s, t, &mut Vec::new()));
    }
    rows.extend(super::connect::rows(s, t));
    rows.extend(preview_tunnel_row(s, t));
    rows.push(permissions(s, t));
    let page = col().w_full().gap(32.0).child(col().key(super::title_key("This machine")).w_full().gap(10.0).child(header).child(c::card(rows, t)));
    let page = if super::permissions::can(s, "access:read") || super::permissions::can(s, "access:write") { page.child(clients(s, t)) } else { page };
    page.children(super::connect_devices::section(s, t))
}

/// Contracts `allowsPreviewTunnel`: the setting is on and no policy switches it off.
fn allows_preview_tunnel(config: &Value) -> bool {
    config["settings"]["enablePreviewTunnel"] == true && config["managedPolicy"]["limits"]["previewTunnel"] != false
}

/// Web's `previewTunnelDenial`: the policy's capability limit, then a lock on the setting itself.
fn preview_tunnel_denial(policy: &Value) -> Option<String> {
    let organization = policy["organization"].as_str().unwrap_or("Your organization");
    if policy["limits"]["previewTunnel"] == false {
        return Some(format!("{organization}'s policy does not allow opening this machine's local servers on other devices."));
    }
    super::permissions::locked_by(Some(policy), "enablePreviewTunnel").map(|org| format!("Managed by {org}."))
}

/// Web's Preview tunnel row, on servers whose `previewTunnelSetting` capability offers it.
fn preview_tunnel_row(s: &App, t: &T) -> Option<El> {
    let config = s.state().config.as_ref().filter(|c| c["environment"]["capabilities"]["previewTunnelSetting"] == true)?;
    let on = allows_preview_tunnel(config);
    let lock = preview_tunnel_denial(&config["managedPolicy"]).or_else(|| {
        (!super::permissions::can(s, "access:write")).then(|| "Your session does not have permission to manage access.".to_owned())
    });
    let control = kit::Switch::new(on)
        .label("Allow the preview tunnel")
        .hide_label()
        .on_toggle(move |s: &mut App| update(s, "enablePreviewTunnel", json!(!on)))
        .build(&kit::theme(t));
    let copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(text("Preview tunnel").font(theme::SM_MEDIUM).color(t.c.foreground))
        .child(
            text("Lets other devices open this machine's local servers: browser tabs loaded on the device, Open on this device, and port forwarding. Off: browser tabs stream from this machine.")
                .font(theme::TEXT_XS)
                .color(t.c.muted_foreground)
                .wrap(),
        );
    Some(
        row()
            .key(super::title_key("Preview tunnel"))
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(32.0)
            .center_y()
            .child(copy)
            .child(super::permissions::gate("preview-tunnel", control, lock)),
    )
}

/// Web's primary environment Version row: the version and address, the update's progress while
/// one runs, and "Update to X" while this server is behind the one this app bundles.
fn version_row(s: &App, t: &T) -> El {
    use crate::chat::server_update::{self as update, Status};
    let config = s.state().config.as_ref();
    let status = update::status(s);
    let description: El = match status {
        Status::Idle => {
            let version = [config.and_then(|c| c["environment"]["serverVersion"].as_str()), display_url(s)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            text(if version.is_empty() { "Loading…".to_owned() } else { version }).font(theme::TEXT_XS.lh(18.0)).color(t.c.muted_foreground).wrap()
        }
        // `ServerUpdateProgress`.
        Status::Running { stage, .. } => row()
            .gap(8.0)
            .center_y()
            .child(dot(t.c.foreground))
            .child(text(stage.label()).font(theme::XS_MEDIUM).color(t.c.foreground)),
        Status::Failed { message, .. } => row()
            .gap(8.0)
            .center_y()
            .min_w(0.0)
            .child(dot(t.c.destructive))
            .child(text(message.clone()).font(theme::TEXT_XS).color(t.c.destructive).truncate().min_w(0.0))
            .help(message.clone()),
    };
    let key = s.ui.env.active.clone();
    let gap = super::machines::version_gap(s, &key);
    let control = match (gap, status) {
        (Some((_, client)), Status::Idle | Status::Failed { .. }) => {
            let label = if matches!(status, Status::Failed { .. }) { "Retry update".to_owned() } else { format!("Update to {client}") };
            kit::Button::new(label).variant("outline").size("sm").on_press(move |s: &mut App| update::start(s, &client)).build(t)
        }
        (_, Status::Idle) if config.is_some() => text("Up to date").font(theme::TEXT_XS).color(t.c.muted_foreground),
        _ => el(),
    };
    row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(32.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(text("Version").key(super::title_key("Version")).font(theme::SM_MEDIUM).color(t.c.foreground))
                .child(description),
        )
        .child(control)
}

/// Web `ManagedByOrganization` in a `ManagedNotice`, above the machine's rows.
fn managed_notice(policy: &Value, t: &T) -> Option<El> {
    let organization = policy["organization"].as_str()?.to_owned();
    let mut line = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .flex_wrap()
        .child(text(format!("This environment is managed by {organization}.")).font(theme::TEXT_XS.lh(19.5)).color(t.c.muted_foreground));
    if let Some(url) = policy["supportUrl"].as_str().filter(|u| !u.is_empty()) {
        let url = url.to_owned();
        line = line.child(
            text("Get help")
                .font(theme::TEXT_XS.lh(19.5))
                .color(t.c.foreground)
                .role("link")
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .on_press(move |s: &mut App| super::auth::open_url(s, &url)),
        );
    }
    Some(
        row()
            .w_full()
            .px(16.0)
            .py(8.0)
            .gap(8.0)
            .items_start()
            .child(icon(&icons::BUILDING, 14.0).color(t.c.muted_foreground).mt(3.0))
            .child(line),
    )
}

/// Web's `<details>` "Permissions" with `SessionPermissions`.
fn permissions(s: &App, t: &T) -> El {
    let state = &s.ui.settings.connections.access;
    let open = state.permissions;
    let summary = row()
        .w_full()
        .min_h(44.0)
        .gap(8.0)
        .center_y()
        .focusable(true)
        .role("button")
        .label("Permissions")
        .expanded(open)
        .child(text("Permissions").font(theme::SM_MEDIUM).color(t.c.foreground))
        .child(
            icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 12.0).color(t.c.muted_foreground),
        )
        .on_press(|s: &mut App| {
            let state = &mut s.ui.settings.connections.access;
            state.permissions = !state.permissions;
        });
    let details = col().w_full().px(16.0).child(summary);
    if !open {
        return details;
    }
    let connected = matches!(s.state().conn, s5_net::Conn::Open);
    details.child(session_permissions(t, super::permissions::reply(s), connected, false))
}

/// Web `SessionPermissions`; `route_context` for a saved environment's row.
pub(super) fn session_permissions(t: &T, session: Option<&Result<Value, Value>>, connected: bool, route_context: bool) -> El {
    match session {
        Some(Ok(session)) if connected && session["authenticated"] == true => {
            let mut list = col().w_full().gap(8.0);
            for pair in SCOPES.chunks(2) {
                list = list.child(row().w_full().gap(24.0).children(pair.iter().map(|(scope, title, _)| {
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(12.0)
                        .items_start()
                        .child(text(*title).font(theme::TEXT_XS).color(t.c.foreground).wrap().grow(1.0))
                        .child(
                            text(if grants(session, scope) { "Allowed" } else { "Not granted" })
                                .font(theme::TEXT_XS)
                                .color(t.c.muted_foreground),
                        )
                })));
            }
            col()
                .w_full()
                .py(12.0)
                .gap(12.0)
                .child(
                    text(if route_context {
                        "These permissions apply to your active route. Other routes may have different permissions."
                    } else {
                        "These permissions apply to this client’s current connection."
                    })
                        .font(theme::TEXT_XS)
                        .color(t.c.muted_foreground)
                        .wrap(),
                )
                .child(list)
        }
        _ => {
            let failed = matches!(session, Some(Err(_)));
            let rejected = matches!(session, Some(Ok(v)) if v["authenticated"] == false);
            text(unavailable(connected, failed, rejected)).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap().py(12.0)
        }
    }
}

/// Web `FoldedSettingsSection` "Authorized clients".
fn clients(s: &App, t: &T) -> El {
    let state = &s.ui.settings.connections.access;
    let snapshot = super::resource(s, "subscribeAuthAccess", json!({})).or(state.scene.as_ref());
    let now = s.now_ms;
    let mut links: Vec<&Value> = snapshot
        .into_iter()
        .filter_map(|v| v["payload"]["pairingLinks"].as_array())
        .flatten()
        .filter(|link| crate::data::ts(link, "expiresAt").is_none_or(|expires| expires > now))
        // T3 Connect devices waiting for approval have their own list.
        .filter(|link| !super::connect_devices::is_request(link))
        .collect();
    links.sort_by_key(|link| std::cmp::Reverse(crate::data::ts(link, "createdAt")));
    let mut sessions: Vec<&Value> =
        snapshot.into_iter().filter_map(|v| v["payload"]["clientSessions"].as_array()).flatten().collect();
    sort_clients(&mut sessions);
    let open = state.clients_open;
    let revoking = state.revoking.is_some();
    let others = snapshot.is_none() || sessions.iter().any(|session| session["current"] != true);
    let header = row()
        .w_full()
        .px(16.0)
        .gap(16.0)
        .center_y()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .min_h(44.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .focusable(true)
                .role("button")
                .label("Authorized clients")
                .expanded(open)
                .child(
                    icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 16.0)
                        .color(t.c.muted_foreground),
                )
                .child(text("Authorized clients").font(theme::SM_MEDIUM).color(t.c.foreground))
                .child(
                    text(summarize(sessions.len(), links.len()))
                        .font(theme::TEXT_XS)
                        .color(t.c.muted_foreground)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .on_press(|s: &mut App| {
                    let state = &mut s.ui.settings.connections.access;
                    state.clients_open = !state.clients_open;
                }),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    kit::Button::new(if revoking { "Revoking…" } else { "Revoke others" })
                        .variant("destructive-outline")
                        .size("xs")
                        .disabled(revoking || !others)
                        .on_press(revoke_others)
                        .build(t),
                )
                .child(kit::Button::new("Create link").size("xs").icon(&icons::PLUS).on_press(open_create).build(t)),
        );
    let mut card = vec![header];
    if !open {
        let newest = state.newest.as_deref();
        if let Some(link) = links.iter().find(|link| newest.is_some() && link["id"].as_str() == newest) {
            card.push(link_row(s, t, link));
        }
        return c::card(card, t);
    }
    if !super::permissions::can(s, "access:read") {
        card.push(
            text("This connection can create access links but cannot view authorized clients.")
                .font(theme::TEXT_XS)
                .color(t.c.muted_foreground)
                .wrap()
                .px(16.0)
                .py(12.0),
        );
        return c::card(card, t);
    }
    let mut rows: Vec<El> = links.iter().map(|link| link_row(s, t, link)).collect();
    rows.extend(sessions.iter().map(|session| client_row(s, t, session)));
    if rows.is_empty() {
        card.push(
            text("No pairing links or client sessions.")
                .font(theme::TEXT_XS)
                .color(t.c.muted_foreground)
                .px(16.0)
                .py(12.0),
        );
        return c::card(card, t);
    }
    let mut list = col().w_full();
    for (i, entry) in rows.into_iter().enumerate() {
        if i > 0 {
            list = list.child(el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.5)));
        }
        list = list.child(entry);
    }
    card.push(kit::scroll_area(
        "authorized-clients",
        col().w_full().max_h(360.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(list),
        t,
    ));
    c::card(card, t)
}

/// `URLSearchParams` form encoding.
fn form_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => (b as char).to_string(),
            b' ' => "+".to_owned(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Web `resolveAdvertisedEndpointPairingUrl`: the hosted app's `/pair` for an HTTPS endpoint it can
/// reach, else the endpoint's own `/pair`; the token rides in the fragment.
fn pairing_url(endpoint: &str, hosted: bool, credential: &str) -> String {
    let token = form_encode(credential);
    if hosted && endpoint.starts_with("https://") {
        return format!("https://app.t3.codes/pair?host={}#token={token}", form_encode(endpoint));
    }
    let origin = match endpoint.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://{}", rest.split(['/', '?', '#']).next().unwrap_or_default()),
        None => endpoint.to_owned(),
    };
    format!("{origin}/pair#token={token}")
}

fn copy_kind(url: &str) -> (&'static str, &'static str) {
    if url.starts_with("https://app.t3.codes/pair") {
        ("Hosted app link copied", "Open it in the browser on the device you want to connect.")
    } else {
        ("Pairing URL copied", "Open it in the client you want to pair to this environment.")
    }
}

fn copy_code(s: &mut App, tx: &mut rune::Tx, code: &str) {
    tx.copy(code.to_owned());
    crate::shell::palette::toast(s, "Pairing code copied", Some("Paste it into another client to finish pairing."));
}

/// Web `PairingLinkListRow`.
fn link_row(s: &App, t: &T, link: &Value) -> El {
    let state = &s.ui.settings.connections.access;
    let id = link["id"].as_str().unwrap_or_default().to_owned();
    let credential = state.credentials.get(&id).cloned();
    let scopes: Vec<&str> = link["permissions"].as_array().or(link["scopes"].as_array()).into_iter().flatten().filter_map(Value::as_str).collect();
    let at = |key: &str| crate::data::ts(link, key).map(|ms| super::tasks::draft::medium_short(crate::data::Zone::Local.wall(ms)));
    let expires = crate::data::ts(link, "expiresAt").map(|e| expires_in(e, s.now_ms)).unwrap_or_default();
    let revoking = state.revoking_link.as_deref() == Some(id.as_str()) && s.ui.settings.pending.values().any(|path| path == REVOKE_LINK);
    let options = crate::desktop::exposure::share_endpoints(s);
    let default = crate::desktop::exposure::pairing_endpoint(s);
    let shareable = credential.as_ref().and_then(|code| {
        let endpoint = default.as_ref().or(options.first())?;
        Some(pairing_url(&endpoint.url, endpoint.hosted_https, code))
    });
    let mut copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            row()
                .min_h(20.0)
                .gap(6.0)
                .center_y()
                .child(dot(t.c.warning).help(format!("Link created at {}", at("createdAt").unwrap_or_default())))
                .child(
                    text(link["label"].as_str().unwrap_or("Pairing link").to_owned())
                        .font(theme::SM_MEDIUM)
                        .color(t.c.foreground),
                ),
        )
        .child(
            // `formatExpiresInLabel` with the absolute time on hover, then `AccessScopeSummary`.
            row()
                .child(text(expires).font(theme::TEXT_XS).color(t.c.muted_foreground).help(at("expiresAt").unwrap_or_default()))
                .child(
                    text(format!(" · {} {}", scopes.len(), if scopes.len() == 1 { "scope" } else { "scopes" }))
                        .font(theme::TEXT_XS)
                        .color(t.c.muted_foreground)
                        .help(std::iter::once("Granted scopes").chain(scopes.iter().copied()).collect::<Vec<_>>().join("\n")),
                ),
        );
    let hint = match (&credential, &shareable) {
        (None, _) => Some("Create a new link to share from this client."),
        (Some(_), None) => Some("Copy the token and pair from another client using this backend's reachable host."),
        _ => None,
    };
    if let Some(hint) = hint {
        copy = copy.child(text(hint).font(theme::TEXT_2XS).color(t.c.muted_foreground.alpha_mul(0.7)).wrap());
    }
    let open = state.share.as_deref() == Some(id.as_str()) && shareable.is_some();
    let mut actions = row().gap(8.0).center_y();
    match (&credential, &shareable) {
        (Some(_), Some(_)) => {
            let toggle = id.clone();
            actions = actions.child(
                kit::Button::new("Share")
                    .variant("outline")
                    .size("xs")
                    .icon(&icons::QR_CODE)
                    .on_press(move |s: &mut App| {
                        let state = &mut s.ui.settings.connections.access;
                        state.share = if state.share.as_deref() == Some(toggle.as_str()) { None } else { Some(toggle.clone()) };
                    })
                    .build(t),
            );
        }
        (Some(code), None) => {
            let code = code.clone();
            actions = actions.child(
                kit::Button::new("Copy code")
                    .variant("outline")
                    .size("xs")
                    .build(t)
                    .on_press_tx(move |s: &mut App, tx| copy_code(s, tx, &code)),
            );
        }
        _ => {}
    }
    let revoke = id.clone();
    actions = actions.child(
        kit::Button::new(if revoking { "Revoking…" } else { "Revoke" })
            .variant("destructive-outline")
            .size("xs")
            .disabled(revoking || !super::permissions::can(s, "access:write"))
            .on_press(move |s: &mut App| {
                s.ui.settings.connections.access.revoking_link = Some(revoke.clone());
                http(s, "POST", REVOKE_LINK, json!({"id": revoke}));
            })
            .build(t),
    );
    let line = row().w_full().gap(12.0).center_y().child(copy).child(actions);
    let (Some(code), true) = (credential, open) else {
        return line.px(16.0).py(12.0);
    };
    let selected = state
        .share_endpoint
        .as_ref()
        .and_then(|key| options.iter().find(|e| &e.key == key))
        .or_else(|| default.as_ref().and_then(|d| options.iter().find(|e| e.key == d.key)))
        .or(options.first());
    let url = selected.map_or_else(|| shareable.clone().unwrap_or_default(), |e| pairing_url(&e.url, e.hosted_https, &code));
    col().w_full().px(16.0).py(12.0).child(line).child(share_panel(t, &options, selected, &url, &code))
}

/// Web's pairing link QR panel: which endpoint to reach this machine through, the link, and its QR code.
fn share_panel(t: &T, options: &[crate::desktop::exposure::Endpoint], selected: Option<&crate::desktop::exposure::Endpoint>, url: &str, code: &str) -> El {
    let mut left = col().grow(1.0).min_w(0.0).gap(12.0);
    if options.len() > 1 {
        let mut group = col().w_full().gap(6.0).role("radiogroup").label("Endpoint the pairing QR code and URL use").child(
            text("Reach this machine via").font(theme::TEXT_2XS).color(t.c.muted_foreground.alpha_mul(0.7)),
        );
        for option in options {
            let on = selected.is_some_and(|e| e.key == option.key);
            let key = option.key.clone();
            let detail = if pairing_url(&option.url, option.hosted_https, code).starts_with("https://app.t3.codes/pair") {
                "Opens the hosted app, no install needed"
            } else {
                option.reach()
            };
            let mut item = row()
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .border(1.0, if on { t.c.foreground.alpha_mul(0.6) } else { t.c.border.alpha_mul(0.5) })
                .role("radio")
                .label(option.label.clone())
                .checked(on)
                .focusable(true)
                .child(text(option.label.clone()).font(theme::XS_MEDIUM).color(if on { t.c.foreground } else { t.c.muted_foreground }))
                .child(text(detail).font(theme::TEXT_2XS).color(t.c.muted_foreground.alpha_mul(0.7)).truncate().shrink().min_w(0.0));
            item = if on { item.fill(t.c.muted.alpha_mul(0.3)) } else { item.hover(t.c.muted.alpha_mul(0.2)) };
            group = group.child(item.on_press(move |s: &mut App| s.ui.settings.connections.access.share_endpoint = Some(key.clone())));
        }
        left = left.child(group);
    }
    let link = url.to_owned();
    left = left.child(
        row()
            .w_full()
            .px(10.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .border(1.0, t.c.border.alpha_mul(0.6))
            .fill(t.c.muted.alpha_mul(0.3))
            .child(text(url.to_owned()).font(theme::mono(theme::TEXT_2XS)).color(t.c.muted_foreground).truncate().grow(1.0).min_w(0.0))
            .child(kit::Button::new("Copy link").variant("ghost").size("xs").build(t).on_press_tx(move |s: &mut App, tx| {
                tx.copy(link.clone());
                let (title, description) = copy_kind(&link);
                crate::shell::palette::toast(s, title, Some(description));
            })),
    );
    let code = code.to_owned();
    left = left.child(
        row().child(kit::Button::new("Copy code only").variant("ghost").size("xs").build(t).on_press_tx(move |s: &mut App, tx| copy_code(s, tx, &code))),
    );
    let mut body = row().w_full().pt(12.0).gap(16.0).items_start().child(left);
    if selected.is_none_or(|e| e.qr_shareable()) {
        body = body.child(el().padding(12.0).radius(12.0).fill(rune::Color::WHITE).child(super::qr::view(url, 168.0)));
    } else {
        body = body.child(
            col().w(192.0).h(192.0).padding(16.0).center().radius(12.0).border(1.0, t.c.border.alpha_mul(0.5)).child(
                text(NO_QR).font(theme::TEXT_2XS).color(t.c.muted_foreground.alpha_mul(0.7)).wrap(),
            ),
        );
    }
    col().w_full().mt(12.0).child(el().w_full().h(1.0).fill(t.c.border.alpha_mul(0.5))).child(body)
}

/// Web `ConnectedClientListRow`.
fn client_row(s: &App, t: &T, client: &Value) -> El {
    let id = client["sessionId"].clone();
    let revoking = s.ui.settings.connections.access.revoking_client.as_deref().is_some_and(|r| Some(r) == id.as_str())
        && s.ui.settings.pending.values().any(|path| path == REVOKE_CLIENT);
    let current = client["current"] == true;
    let live = current || client["connected"] == true;
    let info = &client["client"];
    let joined = [info["os"].as_str(), info["browser"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let label = info["label"]
        .as_str()
        .map(str::to_owned)
        .or((!joined.is_empty()).then_some(joined))
        .unwrap_or_else(|| client["subject"].as_str().unwrap_or("Client").to_owned());
    let device = info["deviceType"].as_str().filter(|d| *d != "unknown").map(|d| {
        let mut chars = d.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
    });
    let bits: Vec<String> = [
        device,
        info["os"].as_str().map(str::to_owned),
        info["browser"].as_str().map(str::to_owned),
        info["ipAddress"].as_str().map(str::to_owned),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut heading = row()
        .min_h(20.0)
        .gap(6.0)
        .center_y()
        .child(dot(if live { t.c.success } else { t.c.muted_foreground.alpha_mul(0.3) }).help(client_status(client, live, crate::data::now_ms())))
        .child(text(label).font(theme::SM_MEDIUM).color(t.c.foreground));
    if current {
        heading = heading.child(
            el().px(4.0)
                .py(2.0)
                .radius(6.0)
                .border(1.0, t.c.border.alpha_mul(0.5))
                .fill(t.c.muted.alpha_mul(0.5))
                .child(text("This device").font(theme::TEXT_3XS).color(t.c.muted_foreground.alpha_mul(0.8))),
        );
    }
    // `AccessScopeSummary`: the count, with the scopes on hover.
    let scopes: Vec<&str> = client["scopes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let scope_count = format!("{} {}", scopes.len(), if scopes.len() == 1 { "scope" } else { "scopes" });
    let granted = std::iter::once("Granted scopes").chain(scopes.iter().copied()).collect::<Vec<_>>().join("\n");
    let detail = bits.into_iter().chain([scope_count]).collect::<Vec<_>>().join(" · ");
    let mut entry = row().w_full().px(16.0).py(12.0).gap(12.0).center_y().child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .child(heading)
            .child(text(detail).font(theme::TEXT_XS).color(t.c.muted_foreground).help(granted)),
    );
    if !current {
        entry = entry.child(
            kit::Button::new(if revoking { "Revoking…" } else { "Revoke" })
                .variant("destructive-outline")
                .size("xs")
                .disabled(revoking || !super::permissions::can(s, "access:write"))
                .on_press(move |s: &mut App| {
                    s.ui.settings.connections.access.revoking_client = id.as_str().map(str::to_owned);
                    http(s, "POST", REVOKE_CLIENT, json!({"sessionId": id}));
                })
                .build(t),
        );
    }
    entry
}

/// `ConnectedClientListRow`'s status-dot tooltip.
fn client_status(client: &Value, live: bool, now: i64) -> String {
    let last = crate::data::ts(client, "lastConnectedAt");
    match (live, last) {
        (true, Some(at)) => format!("Connected for {}", elapsed_label(now - at)),
        (true, None) => "Connected".into(),
        (false, Some(at)) => format!("Last connected at {}", super::tasks::draft::medium_short(crate::data::Zone::Local.wall(at))),
        (false, None) => "Not connected yet.".into(),
    }
}

/// `formatElapsedDurationLabel`.
fn elapsed_label(ms: i64) -> String {
    let seconds = ms / 1000;
    match seconds {
        _ if seconds < 5 => "just now".into(),
        _ if seconds < 60 => format!("{seconds}s"),
        _ if seconds < 3600 => format!("{}m", seconds / 60),
        _ if seconds < 86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

pub(super) const REVOKE_CLIENT: &str = "/api/auth/clients/revoke";
pub(super) const REVOKE_LINK: &str = "/api/auth/pairing-links/revoke";
const NO_QR: &str = "No QR for this endpoint. Another device scanning a loopback link would dial itself; copy the URL for use on this machine instead.";

fn revoke_others(s: &mut App) {
    if s.ui.settings.connections.access.revoking.is_some() {
        return;
    }
    let id = s.src.net().map(|net| net.http_request("POST", "/api/auth/clients/revoke-others", json!({})));
    s.ui.settings.connections.access.revoking = id;
}

fn open_create(s: &mut App) {
    let state = &mut s.ui.settings.connections.access;
    state.create = true;
    state.scopes = STANDARD.to_vec();
    state.label.clear();
    state.create_error = None;
}

fn close_create(s: &mut App) {
    s.ui.settings.connections.access.create = false;
}

fn set_scopes(s: &mut App, scopes: &[&'static str]) {
    let state = &mut s.ui.settings.connections.access;
    if state.creating.is_none() {
        state.scopes = scopes.to_vec();
    }
}

fn create(s: &mut App) {
    let state = &s.ui.settings.connections.access;
    let scopes = selected(&state.scopes, &delegatable(super::permissions::reply(s)));
    if state.creating.is_some() || scopes.is_empty() {
        return;
    }
    let mut payload = json!({"scopes": scopes});
    let label = state.label.text.trim();
    if !label.is_empty() {
        payload["label"] = json!(label);
    }
    let id = s.src.net().map(|net| net.http_request("POST", "/api/auth/pairing-token", payload));
    let state = &mut s.ui.settings.connections.access;
    state.create_error = None;
    state.creating = id;
}

/// Web `AuthorizedClientsHeaderAction`'s dialog.
fn create_dialog(s: &App, t: &T, layers: &mut Vec<El>) {
    let state = &s.ui.settings.connections.access;
    if !state.create {
        return;
    }
    let creating = state.creating.is_some();
    let delegatable = delegatable(super::permissions::reply(s));
    let chosen = selected(&state.scopes, &delegatable);
    let k = kit::theme(t);
    let mut options = col().w_full();
    for (i, (scope, title, description)) in SCOPES.into_iter().filter(|(scope, ..)| delegatable.contains(scope)).enumerate() {
        if i > 0 {
            options = options.child(el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.6)));
        }
        let checked = state.scopes.contains(&scope);
        options = options.child(
            row()
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(12.0)
                .items_start()
                .hover(t.c.muted.alpha_mul(0.4))
                .child(kit::Checkbox::new(checked).hide_label().label(title).disabled(creating).build(&k).mt(2.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(title).font(theme::XS_MEDIUM).color(t.c.foreground))
                        .child(text(description).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap()),
                )
                .on_press(move |s: &mut App| {
                    let state = &mut s.ui.settings.connections.access;
                    if state.creating.is_none() {
                        state.scopes = toggle_scope(&state.scopes, scope, !checked);
                    }
                }),
        );
    }
    let mut permissions = col()
        .w_full()
        .gap(12.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text("Permissions").font(theme::XS_MEDIUM).color(t.c.foreground))
                        .child(text("Limit what the paired client can do.").font(theme::TEXT_XS).color(t.c.muted_foreground)),
                )
                .child(
                    row()
                        .gap(4.0)
                        .child(
                            kit::Button::new("Read only")
                                .variant("outline")
                                .size("xs")
                                .disabled(creating)
                                .on_press(|s: &mut App| set_scopes(s, &READ_ONLY))
                                .build(t),
                        )
                        .child(
                            kit::Button::new("Standard")
                                .variant("outline")
                                .size("xs")
                                .disabled(creating)
                                .on_press(|s: &mut App| set_scopes(s, &STANDARD))
                                .build(t),
                        ),
                ),
        )
        .child(kit::scroll_area(
            "pairing-scopes",
            col()
                .w_full()
                .max_h(280.0)
                .radius(8.0)
                .border(1.0, t.c.input)
                .fill(t.c.muted.alpha_mul(0.25))
                .scroll(rune::ScrollSpec { stick_bottom: false })
                .child(options),
            t,
        ));
    if chosen.is_empty() {
        permissions =
            permissions.child(text("Select at least one permission.").font(theme::TEXT_XS).color(t.c.destructive));
    } else if chosen.contains(&"access:write") {
        permissions = permissions.child(
            text("This client can create or revoke access for other devices.").font(theme::TEXT_XS).color(t.c.warning),
        );
    }
    let mut body = col()
        .w_full()
        .gap(16.0)
        .child(
            col().w_full().gap(6.0).child(text("Client label (optional)").font(theme::XS_MEDIUM).color(t.c.foreground)).child(
                kit::Input::new(&state.label)
                    .placeholder("e.g. Living room iPad")
                    .disabled(creating)
                    .on_edit(|s: &mut App| &mut s.ui.settings.connections.access.label)
                    .on_submit(|s: &mut App, _| create(s))
                    .build(t)
                    .single_line(),
            ),
        )
        .child(permissions);
    if let Some(error) = &state.create_error {
        body = body.child(text(format!("Could not create pairing URL. {error}")).font(theme::TEXT_XS).color(t.c.destructive).wrap());
    }
    kit::Dialog::new("create-pairing-link", "Create pairing link")
        .open(true)
        .description("Generate a one-time link that another device can use to pair with this backend as an authorized client.")
        .width(448.0)
        .on_close(close_create)
        .child(body)
        .child(
            row()
                .gap(8.0)
                .child(kit::Button::new("Cancel").variant("outline").disabled(creating).on_press(close_create).build(t))
                .child(
                    kit::Button::new(if creating { "Creating…" } else { "Create link" })
                        .disabled(creating || chosen.is_empty())
                        .on_press(create)
                        .build(t),
                ),
        )
        .build(t, layers);
}

/// Web `EnvironmentIconMenu` in the machine's "⋯" menu.
fn machine_menu(s: &App, t: &T, layers: &mut Vec<El>) {
    let state = &s.ui.settings.connections.access;
    if !state.menu {
        return;
    }
    let (resolved, detected, known) = kinds(s);
    let close = |s: &mut App| {
        let state = &mut s.ui.settings.connections.access;
        state.menu = false;
        state.icon_menu = false;
    };
    let lock = super::connections::icon_lock(s.state().config.is_some(), super::permissions::can(s, "settings:write"));
    let mut entries: Vec<MenuEntry> = lock
        .into_iter()
        .flat_map(|lock| [MenuEntry::item(MenuItem::new(lock).disabled(true)), MenuEntry::Separator])
        .collect();
    entries.extend(KINDS.into_iter().map(|(kind, label)| {
            let detected = detected.to_owned();
            let mut item = MenuItem::new(label).icon(machine_icon(kind)).radio(kind == resolved).disabled(lock.is_some());
            if kind == detected {
                item = item.trailing(
                    text(if known { "detected" } else { "default" }).font(theme::TEXT_XS).color(t.c.muted_foreground),
                );
            }
            MenuEntry::item(item.on_select(move |s: &mut App| {
                update(s, "environmentIcon", icon_setting(kind, &detected));
                close(s);
            }))
        }));
    Menu::new("access-machine-menu")
        .anchor("access-machine-more")
        .width(200.0)
        .placement(Placement::BottomEnd)
        .gutter(4.0)
        .open(true)
        .on_close(close)
        .item(
            MenuItem::new("Icon")
                .icon(machine_icon(resolved))
                .submenu(entries, state.icon_menu)
                .submenu_min_width(200.0)
                .on_submenu_change(|s: &mut App, open| s.ui.settings.connections.access.icon_menu = open),
        )
        .overlay(&kit::theme(t), layers);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_labels_match_web_format_expires_in_label() {
        let now = 1_000_000;
        for (seconds, label) in [
            (0, "Expired"),
            (3, "Expires in a moment"),
            (42, "Expires in 42s"),
            (300, "Expires in 5m"),
            (303, "Expires in 5m 3s"),
            (7200, "Expires in 2h"),
            (7265, "Expires in 2h 1m 5s"),
            (86_400, "Expires in 1d"),
            (86_401, "Expires in 1d 1s"),
            (93_600, "Expires in 1d 2h"),
        ] {
            assert_eq!(expires_in(now + seconds * 1000, now), label, "{seconds}s");
        }
    }

    #[test]
    fn client_status_reads_like_web_connected_client_rows() {
        let now = 1_000_000_000;
        let at = |ms_ago: i64| json!({"lastConnectedAt": crate::settings::tasks::draft::iso(now - ms_ago)});
        assert_eq!(client_status(&at(3_000), true, now), "Connected for just now");
        assert_eq!(client_status(&at(42_000), true, now), "Connected for 42s");
        assert_eq!(client_status(&at(7_200_000), true, now), "Connected for 2h");
        assert_eq!(client_status(&at(3 * 86_400_000), true, now), "Connected for 3d");
        assert_eq!(client_status(&json!({}), true, now), "Connected");
        assert_eq!(client_status(&json!({}), false, now), "Not connected yet.");
        assert!(client_status(&at(60_000), false, now).starts_with("Last connected at "));
    }

    #[test]
    fn summary_counts_clients_and_pairing_links() {
        assert_eq!(summarize(1, 0), "1 client");
        assert_eq!(summarize(2, 1), "2 clients · 1 pairing link");
        assert_eq!(summarize(0, 3), "0 clients · 3 pairing links");
    }

    #[test]
    fn terminal_scopes_travel_together() {
        let all = ["terminal:read", "terminal:operate", "files:read"];
        assert_eq!(toggle_scope(&all, "terminal:read", false), ["files:read"]);
        assert_eq!(toggle_scope(&["files:read"], "terminal:operate", true), ["files:read", "terminal:operate", "terminal:read"]);
        assert_eq!(toggle_scope(&all, "terminal:operate", false), ["terminal:read", "files:read"]);
    }

    #[test]
    fn session_grants_follow_permissions_then_scopes_then_legacy_parents() {
        let session = json!({"authenticated": true, "permissions": ["terminal:read"], "scopes": ["orchestration:read"]});
        assert!(grants(&session, "terminal:read"));
        assert!(!grants(&session, "orchestration:read"), "permissions win over scopes");
        let legacy = json!({"authenticated": true, "scopes": ["orchestration:operate"], "auth": {}});
        assert!(grants(&legacy, "filesystem:write"));
        assert!(!grants(&legacy, "filesystem:read"));
        let modern = json!({"authenticated": true, "scopes": ["orchestration:operate"], "auth": {"serverUpdateScope": "environment:maintain"}});
        assert!(!grants(&modern, "filesystem:write"));
        assert!(!grants(&json!({"authenticated": false, "scopes": ["orchestration:read"]}), "orchestration:read"));
        let w = "source-control:write";
        assert!(grants(&json!({"authenticated": true, "scopes": [w]}), w));
        assert!(grants(&json!({"authenticated": true, "scopes": ["orchestration:operate"], "auth": {}}), w));
        assert!(!grants(&json!({"authenticated": true, "scopes": ["orchestration:operate"], "auth": {"serverUpdateScope": "server:update"}}), w));
        assert!(!grants(&json!({"authenticated": true, "scopes": [w], "permissions": ["orchestration:read"]}), w));
        assert!(!grants(&json!({"authenticated": false, "scopes": [w]}), w));
        assert!(grants(&json!({"authenticated": true, "scopes": ["orchestration:operate"]}), "settings:write"));
        assert!(grants(&json!({"authenticated": true, "scopes": ["terminal:operate"]}), "terminal:read"));
        assert!(!grants(&json!({"authenticated": true, "scopes": ["orchestration:read"]}), "settings:write"));
        let picked = selected(&STANDARD, &delegatable(Some(&Ok(session))));
        assert_eq!(picked, ["terminal:read"]);
    }

    #[test]
    fn clients_sort_current_then_connected_then_newest() {
        let rows = [
            json!({"sessionId": "old", "current": false, "connected": false, "issuedAt": "2026-01-01T00:00:00.000Z"}),
            json!({"sessionId": "new", "current": false, "connected": false, "issuedAt": "2026-02-01T00:00:00.000Z"}),
            json!({"sessionId": "live", "current": false, "connected": true, "issuedAt": "2025-01-01T00:00:00.000Z"}),
            json!({"sessionId": "me", "current": true, "connected": true, "issuedAt": "2024-01-01T00:00:00.000Z"}),
        ];
        let mut sorted: Vec<&Value> = rows.iter().collect();
        sort_clients(&mut sorted);
        let ids: Vec<&str> = sorted.iter().map(|v| v["sessionId"].as_str().unwrap()).collect();
        assert_eq!(ids, ["me", "live", "new", "old"]);
    }

    #[test]
    fn pairing_urls_follow_web_resolve_advertised_endpoint_pairing_url() {
        assert_eq!(pairing_url("http://192.168.1.4:3773", false, "AB c/d"), "http://192.168.1.4:3773/pair#token=AB+c%2Fd");
        assert_eq!(pairing_url("http://192.168.1.4:3773/x?y", false, "t"), "http://192.168.1.4:3773/pair#token=t");
        assert_eq!(
            pairing_url("https://box.tail.ts.net", true, "t"),
            "https://app.t3.codes/pair?host=https%3A%2F%2Fbox.tail.ts.net#token=t"
        );
        assert_eq!(pairing_url("http://box:1", true, "t"), "http://box:1/pair#token=t", "the hosted app needs HTTPS");
        assert_eq!(copy_kind("https://app.t3.codes/pair?host=x#token=t").0, "Hosted app link copied");
    }

    #[test]
    fn the_preview_tunnel_follows_web_allows_preview_tunnel_and_its_denial() {
        let on = json!({"settings": {"enablePreviewTunnel": true}});
        assert!(allows_preview_tunnel(&on));
        assert!(!allows_preview_tunnel(&json!({"settings": {"enablePreviewTunnel": false}})));
        let limited = json!({"settings": {"enablePreviewTunnel": true}, "managedPolicy": {"organization": "Acme", "limits": {"previewTunnel": false}}});
        assert!(!allows_preview_tunnel(&limited), "a policy switches it off whatever the setting says");
        assert_eq!(
            preview_tunnel_denial(&limited["managedPolicy"]).as_deref(),
            Some("Acme's policy does not allow opening this machine's local servers on other devices.")
        );
        let locked = json!({"organization": "Acme", "lockedSettings": ["enablePreviewTunnel"]});
        assert_eq!(preview_tunnel_denial(&locked).as_deref(), Some("Managed by Acme."));
        assert_eq!(preview_tunnel_denial(&Value::Null), None);
    }

    #[test]
    fn icon_setting_and_permissions_copy() {
        assert_eq!(icon_setting("laptop", "laptop"), Value::Null);
        assert_eq!(icon_setting("cloud", "server"), json!("cloud"));
        assert_eq!(unavailable(true, true, false), "Could not verify your permissions. Retrying automatically.");
    }
}

/// Scene: a pairing link this window just created, its QR share panel open.
pub(super) fn scene_share(s: &mut App) {
    // Without the page, the first poll resets this state as a page change.
    s.ui.settings.connections.page = Some("access".into());
    crate::scene_clock(s);
    let iso = crate::settings::tasks::draft::iso;
    let (created, expires) = (iso(s.now_ms), iso(s.now_ms + 15 * 60_000));
    let state = &mut s.ui.settings.connections.access;
    state.scene = Some(json!({"payload": {
        "pairingLinks": [{"id": "link-1", "label": "Phone", "createdAt": created, "expiresAt": expires, "scopes": ["orchestration:read", "orchestration:operate"]}],
        "clientSessions": [{"sessionId": "s-1", "current": true, "connected": true, "client": {"label": "This desktop", "os": "Linux"}}],
    }}));
    state.clients_open = true;
    state.credentials.insert("link-1".into(), "ABCD-EFGH-JKLM".into());
    state.share = Some("link-1".into());
}

/// Scene: this machine run under an organization's managed policy.
pub(super) fn scene_managed(s: &mut App) {
    if let crate::data::Source::Fixture(state) = &mut s.src {
        if let Some(config) = state.config.as_mut() {
            config["managedPolicy"] = json!({"organization": "Acme Corp", "supportUrl": "https://acme.example/help"});
        }
    }
}

/// Scene: a server that offers the preview tunnel switch, on or denied by policy.
pub(super) fn scene_preview_tunnel(s: &mut App, denied: bool) {
    if let crate::data::Source::Fixture(state) = &mut s.src {
        if let Some(config) = state.config.as_mut() {
            config["environment"]["capabilities"]["previewTunnelSetting"] = json!(true);
            config["settings"]["enablePreviewTunnel"] = json!(true);
            if denied {
                config["managedPolicy"] = json!({"organization": "Acme Corp", "limits": {"previewTunnel": false}});
            }
        }
    }
}
