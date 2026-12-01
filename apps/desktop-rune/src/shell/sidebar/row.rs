//! Thread rows (`SidebarThreadRow`): cards for Pinned / Active / Working, slim rows for the
//! Snoozed and Settled shelves, and the list that lays them out and drags them.

use rune::{Color, Cursor, Cx, Drag, El, PointerPress, Phase, ScrollSpec, Tx, col, el, icon, row, spacer, text};

use super::chrome::{self, Tone};
use super::logic::{self, Item, Marker, Section, Status, Thread, Verb};
use super::{Dragging, Model, Shelf, brand};
use crate::icons as i;
use crate::theme::{self, AlphaMul, BOLD, T, mono, radius, tw};
use crate::App;
use serde_json::Value;

fn hue(index: usize, dark: bool) -> Color {
    const DARK: [Color; 18] = [
        tw::GRAY_400, tw::RED_400, tw::ORANGE_400, tw::AMBER_400, tw::YELLOW_400, tw::LIME_400, tw::GREEN_400, tw::EMERALD_400, tw::TEAL_400,
        tw::CYAN_400, tw::SKY_400, tw::BLUE_400, tw::INDIGO_400, tw::VIOLET_400, tw::PURPLE_400, tw::FUCHSIA_400, tw::PINK_400, tw::ROSE_400,
    ];
    const LIGHT: [Color; 18] = [
        tw::GRAY_600, tw::RED_600, tw::ORANGE_600, tw::AMBER_600, tw::YELLOW_600, tw::LIME_600, tw::GREEN_600, tw::EMERALD_600, tw::TEAL_600,
        tw::CYAN_600, tw::SKY_600, tw::BLUE_600, tw::INDIGO_600, tw::VIOLET_600, tw::PURPLE_600, tw::FUCHSIA_600, tw::PINK_600, tw::ROSE_600,
    ];
    if dark { DARK[index] } else { LIGHT[index] }
}

/// `ProjectFavicon` without an icon: the name's monogram on a 14% tint of its colour, its 16-unit
/// viewBox scaled to `size`.
pub(super) fn monogram_at(t: &T, name: &str, dim: bool, size: f32) -> El {
    let k = size / 16.0;
    let glyphs = logic::monogram(name);
    let color = if dim { t.sb.sidebar_muted_foreground } else { hue(logic::project_color(name), t.dark) };
    // The SVG stretches two glyphs to 12px (`textLength`); tracking does the same here.
    let tracking = if glyphs.chars().count() > 1 { 1.05 } else { 0.0 };
    el().size(size, size)
        .shrink()
        .radius(size / 4.0)
        .fill(color.alpha(0.14))
        .center()
        .opacity(if dim { 0.4 } else { 1.0 })
        .child(text(glyphs).font(mono(rune::TextStyle::new(8.25 * k, BOLD)).lh(size).tracking(tracking * k)).color(color))
}

/// The provider mark at 14px, 60% opaque (`ProviderInstanceIcon`).
fn provider_icon(t: &T, model: &Model, th: &Thread, text_color: Color) -> Option<El> {
    let driver = model.drivers.get(&th.provider).map(String::as_str).unwrap_or(th.provider.as_str());
    provider_mark(t, driver, text_color, 14.0)
}

/// `ProviderInstanceIcon` for a driver at `size`, 60% opaque.
pub(crate) fn provider_mark(t: &T, driver: &str, text_color: Color, size: f32) -> Option<El> {
    let mark = match driver {
        "codex" => icon(&brand::OPENAI, size).color(text_color),
        "claudeAgent" => icon(&brand::CLAUDE, size).color(rune::color::hex("#d97757").unwrap_or(text_color)),
        "acpRegistry" => icon(&brand::ACP_REGISTRY, size).color(if t.dark { Color::WHITE } else { Color::BLACK }),
        "opencode" => {
            let (frame, inner) = if t.dark { ("#F1ECEC", "#4B4646") } else { ("#211E1E", "#CFCECD") };
            el().size(size, size)
                .child(icon(&brand::OPENCODE, size).color(rune::color::hex(frame).unwrap_or(text_color)).absolute(0.0, 0.0))
                .child(icon(&brand::OPENCODE_INNER, size).color(rune::color::hex(inner).unwrap_or(text_color)).absolute(0.0, 0.0))
        }
        _ => crate::chat::composer::provider_mark(t, driver, size)?,
    };
    Some(mark.shrink().opacity(0.6))
}

/// The card's top-right status (`topStatus`): label, icon and colour, or none for a plain time.
fn top_status(t: &T, model: &Model, th: &Thread, status: Status) -> Option<(&'static rune::Icon, String, Color)> {
    let since = |at: Option<i64>| at.map(|a| format!(" {}", logic::duration_label(model.now - a))).unwrap_or_default();
    Some(match status {
        Status::Working => {
            let label = if th.goal_active { "Goal" } else { "Working" };
            (&i::CIRCLE_DASHED, format!("{label}{}", since(th.working_started_at())), t.sb.info_foreground)
        }
        Status::Waiting => (&i::CIRCLE_DOT_DASHED, format!("Waiting{}", since(th.run.as_ref().and_then(|r| r.completed_at))), t.sb.muted_foreground),
        Status::Approval => (&i::SHIELD_QUESTION_MARK, "Approval".into(), t.sb.warning_foreground),
        Status::Input => (&i::MESSAGE_CIRCLE_QUESTION_MARK, "Input".into(), if t.dark { tw::INDIGO_300 } else { tw::INDIGO_600 }),
        Status::Request => (&i::USER_ROUND, "Request".into(), t.sb.guest_foreground),
        Status::Limited => (&i::CIRCLE_ALERT, "Limited".into(), t.sb.warning_foreground),
        Status::Failed => (&i::CIRCLE_ALERT, "Failed".into(), t.sb.error_foreground),
        Status::Ready if th.woke(model.now) => (&i::ALARM_CLOCK, "Woke".into(), t.sb.warning_foreground),
        Status::Ready if th.unread() => (&i::CIRCLE_CHECK, "Done".into(), t.sb.success_foreground),
        _ => return None,
    })
}

fn verb_icon(v: Verb) -> &'static rune::Icon {
    match v {
        Verb::Pin => &i::PIN,
        Verb::Unpin => &i::PIN_OFF,
        Verb::Settle => &i::CIRCLE_CHECK,
        Verb::Unsettle => &i::UNDO_2,
        Verb::Wake => &i::ALARM_CLOCK_OFF,
    }
}

/// The badge that replaces the status slot while a row is dragged across a section.
fn verb_badge(t: &T, v: Verb) -> El {
    row()
        .ml(4.0)
        .h(20.0)
        .gap(4.0)
        .px(6.0)
        .radius(radius::SM)
        .border(1.0, t.sb.primary.alpha_mul(0.4))
        .fill(t.sb.primary.alpha_mul(0.1))
        .center_y()
        .shrink()
        .child(icon(verb_icon(v), 12.0).color(t.sb.primary))
        .child(text(v.label()).font(theme::weight(theme::TEXT_2XS, theme::MEDIUM)).color(t.sb.primary))
}

/// A small text action that appears over the time on hover (Snooze, Settle, Wake, Un-settle).
/// A hover action's accessible name, and its tooltip where the web gives one.
fn named(e: El, name: &str, tip: bool) -> El {
    let e = e.role("button").label(name);
    if tip { e.help(name) } else { e }
}

pub(super) fn hover_action(t: &T, key: String, glyph: &'static rune::Icon, size: f32, label: Option<&str>, px: f32) -> El {
    let mut b = row()
        .key(key)
        .h_full()
        .px(px)
        .gap(if label.is_some() { 4.0 } else { 2.0 })
        .radius(radius::MD)
        .center_y()
        .hover_alone()
        .hover_group()
        .cursor(Cursor::Pointer)
        .child(icon(glyph, size).color(t.sb.muted_foreground).group_color(t.sb.foreground));
    if let Some(l) = label {
        b = b.child(text(l).font(theme::TEXT_XS).color(t.sb.muted_foreground).group_color(t.sb.foreground));
    }
    b
}

pub struct RowCtx<'a> {
    pub section: Section,
    pub hovered: bool,
    pub dragging: Option<(f32, Option<Verb>)>,
    pub over: Option<&'a str>,
    /// Where the drag projection moves this row, or `None` while it hides it.
    pub shift: Option<f32>,
    /// A row under a boring-sidebar project folder: indented, without a favicon.
    pub folder: bool,
    /// The jump shortcut shown in place of the time while its modifiers are held.
    pub jump: Option<String>,
}

/// Applies the drag: the dragged row follows the pointer above the rest, peers slide to their
/// projected slots (dnd-kit's transforms, without its 200ms transition).
fn place(li: El, rc: &RowCtx) -> El {
    match (rc.dragging, rc.shift) {
        (Some((dy, _)), _) => li.offset(0.0, dy).raise().instant_changes(),
        (None, Some(0.0)) => li,
        (None, Some(dy)) => li.offset(0.0, dy),
        (None, None) => li.opacity(0.0),
    }
}

/// The press/drag/menu wiring every row shares: a click opens (Cmd toggles, Shift extends the
/// selection), a drag past `DRAG_DISTANCE` moves it, a secondary press opens the menu.
fn interactive(e: El, t: &T, th: &Thread, section: Section, over: Option<String>) -> El {
    let (id, hid, mid) = (th.id.clone(), th.id.clone(), th.id.clone());
    super::drop_target(e.key(format!("sb-row-{}", th.id)), &th.id)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(2.0, -2.0, t.sb.ring)
        .on_hover_change(move |s: &mut App, on, _: &mut Tx| {
            let ui = &mut s.ui.shell.sidebar;
            if on {
                ui.hover = Some(hid.clone());
            } else if ui.hover.as_deref() == Some(hid.as_str()) {
                ui.hover = None;
            }
        })
        .on_secondary_press(move |s: &mut App, at: PointerPress, _: &mut Tx| {
            let bulk = s.ui.shell.sidebar.selected.contains(&mid);
            s.ui.shell.sidebar.menu = Some(if bulk { super::menu::Menu::bulk(mid.clone(), at.x, at.y) } else { super::menu::Menu::new(mid.clone(), at.x, at.y) });
        })
        .on_double_press({
            let id = th.id.clone();
            move |s: &mut App| super::start_rename(s, &id)
        })
        .on_key({
            let id = th.id.clone();
            move |s: &mut App, e: &rune::KeyEvent, tx: &mut Tx| {
                let plain = !(e.mods.shift || e.mods.ctrl || e.mods.alt || e.mods.logo || e.mods.cmd);
                match e.key {
                    rune::Key::Enter => super::open_thread(s, &id),
                    rune::Key::Text(ref k) if k == " " => super::open_thread(s, &id),
                    rune::Key::Function(2) => super::start_rename(s, &id),
                    // `sidebarTree`: Left moves to the row's folder or shelf; a row has no children.
                    rune::Key::Left if plain => {
                        if let Some(parent) = super::tree_parent(&Model::build(s), &id) {
                            super::focus_row(s, parent, tx);
                        }
                    }
                    rune::Key::Right if plain => {}
                    _ => return false,
                }
                true
            }
        })
        .on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| {
            let far = d.dx.hypot(d.dy) >= super::DRAG_DISTANCE;
            // Layout points per window point (the app zoom).
            let per = crate::desktop::from_window(1.0, 1.0).0;
            match d.phase {
                Phase::Down => {
                    let ui = &mut s.ui.shell.sidebar;
                    ui.card = None;
                    ui.press = ui.hover_rect.get().map(|r| (r, r[0] + d.start_x, r[1] + d.start_y));
                }
                // The boring sidebar's rows don't drag.
                Phase::Move if super::boring(s) => {}
                // `useSortable({ disabled: !canOperateThread })`: a read-only row doesn't drag.
                Phase::Move if s.ui.shell.sidebar.drag.is_none() && !super::can_operate_id(s, &id) => {}
                Phase::Move => {
                    let ui = &mut s.ui.shell.sidebar;
                    if ui.drag.is_some() || far {
                        let at = ui.press.map_or((0.0, 0.0), |(_, x, y)| (x + d.dx * per, y + d.dy * per));
                        // `isOutsideSidebarList`: leaving the list sideways turns the drag into context.
                        let context = ui.press.is_some_and(|(r, _, _)| section == Section::Working || at.0 < r[0] || at.0 > r[0] + r[2]);
                        let scroll = ui.drag.as_ref().map_or(Some(ui.list_y.get()), |g| g.scroll);
                        let edge = ui.drag_edge.get();
                        ui.drag = Some(Dragging { key: id.clone(), section, dy: d.dy, context, at, scroll });
                        ui.hover = None;
                        // Auto-scroll: near an edge, each move reveals the next item past the target.
                        let over = ui.drag_over.borrow().clone().or_else(|| over.clone());
                        if edge != 0 && !context
                            && let Some(over) = &over
                        {
                            let model = Model::build(s);
                            let items = model.items(&s.ui.shell.sidebar);
                            if let Some(n) = items.iter().position(|it| it.id() == *over) {
                                let next = (n as isize + edge as isize).clamp(0, items.len() as isize - 1) as usize;
                                tx.scroll_into_view(item_key(&items[next]));
                            }
                        }
                    }
                }
                Phase::Up => {
                    let ui = &mut s.ui.shell.sidebar;
                    let was = ui.drag.take();
                    let target = ui.drag_target.take();
                    ui.press = None;
                    if d.cancelled() {
                        return;
                    }
                    match was {
                        Some(g) if g.context => {
                            tx.instant();
                            let ids = super::dragged_ids(s, &Model::build(s), &id);
                            tx.element_at_in("composer", g.at.0 / per, g.at.1 / per, move |s: &mut App, picked: Option<rune::Picked>, _: &mut Tx| {
                                if picked.is_some() {
                                    super::add_thread_contexts(s, &ids);
                                }
                            });
                        }
                        Some(_) => {
                            if let Some(target) = target {
                                let model = Model::build(s);
                                let plan = model.plan(&id, section, &target);
                                super::apply_plan(s, &id, plan);
                            }
                            tx.instant();
                        }
                        None => click(s, &id, tx.mods()),
                    }
                }
            }
        })
}

/// Opens the row's hover card after the sidebar's 150ms tooltip delay (no repaint while waiting).
fn card_trigger(li: El, id: &str) -> El {
    let id = id.to_owned();
    li.hover_delays(std::time::Duration::from_millis(150), std::time::Duration::ZERO)
        .on_hover_change(move |s: &mut App, on, _: &mut Tx| {
            let ui = &mut s.ui.shell.sidebar;
            if on {
                ui.card = Some(id.clone());
            } else if ui.card.as_deref() == Some(id.as_str()) {
                ui.card = None;
            }
        })
}

/// `ThreadHoverCard`: title, then project, environment, branch and model, right of the row.
pub fn hover_card(s: &App, model: &Model, t: &T, overlays: &mut Vec<El>) {
    let ui = &s.ui.shell.sidebar;
    let Some(id) = ui.card.as_deref() else { return };
    if ui.menu.is_some() || ui.drag.is_some() || ui.rename.as_ref().is_some_and(|(r, _)| r == id) {
        return;
    }
    let Some(th) = model.threads.iter().find(|th| th.id == id) else { return };
    let k = crate::kit::theme(t);
    let detail = |glyph: El, label: String| {
        row().gap(8.0).center_y().min_w(0.0)
            .child(glyph)
            .child(text(label).font(theme::TEXT_XS).color(t.c.foreground.alpha_mul(0.75)).truncate().shrink())
    };
    let mut rows = col().gap(6.0).pl(2.0).min_w(0.0);
    let project = model.project(th);
    if !project.is_empty() {
        rows = rows.child(detail(monogram_at(t, project, false, 12.0), project.to_string()));
    }
    let raw = s.state().threads.iter().find(|v| crate::data::s(v, "id") == id);
    // The web names the machine only once projects span environments.
    if let Some(raw) = raw.filter(|_| crate::env::spans(s)) {
        rows = rows.child(detail(icon(&i::SERVER, 12.0).color(t.c.muted_foreground).shrink(), crate::env::label(s, &crate::env::of(s, raw))));
    }
    // The row's own server: its projects, checkouts and providers.
    let state = th.env.as_deref().and_then(|key| crate::env::source(s, key)).map_or(s.state(), |src| src.state());
    let warn = |glyph: &'static rune::Icon, label: &str, color: rune::Color| {
        row().gap(8.0).items_start().min_w(0.0)
            .child(icon(glyph, 12.0).color(color).mt(2.0).shrink())
            .child(text(label.to_string()).font(theme::TEXT_XS).color(color).wrap().grow(1.0).min_w(0.0))
    };
    if let Some(branch) = &th.branch {
        rows = rows.child(detail(icon(&i::GIT_BRANCH, 12.0).color(t.c.muted_foreground).shrink(), branch.clone()));
        // `resolveLocalCheckoutBranchMismatch` against the project checkout's current branch.
        let root = state.projects.iter().find(|p| crate::data::s(p, "id") == th.project_id).map(|p| crate::data::s(p, "workspaceRoot")).unwrap_or("");
        let current = state.vcs.get(root).map(|v| crate::data::s(&v["local"], "refName")).unwrap_or("");
        if crate::chat::details::branch_mismatch(branch, th.worktree.as_deref().unwrap_or(""), current).is_some() {
            rows = rows.child(warn(&i::CIRCLE_ALERT, "You're currently checked out on another branch.", t.sb.warning_foreground));
        }
    }
    if let Some(note) = super::pressure::thread_note(s, super::env_key(s, th), &th.id) {
        rows = rows.child(warn(&i::TRIANGLE_ALERT, &note, t.sb.warning_foreground));
    }
    let config = super::config_of(s, th);
    let providers = config.and_then(|c| c["providers"].as_array()).map(Vec::as_slice).unwrap_or(&[]);
    // `modelInstanceId`: the running instance, else the one the thread selected.
    let instance = raw.and_then(|v| v["runtime"]["providerInstanceId"].as_str().or(v["modelSelection"]["instanceId"].as_str())).unwrap_or(&th.provider).to_string();
    let slug = raw.map(|v| crate::data::s(&v["modelSelection"], "model").to_string()).unwrap_or_default();
    if let Some(driver) = model.drivers.get(&th.provider).filter(|_| !slug.is_empty()) {
        let mut label = crate::chat::composer::model_name(s, &th.provider, &slug);
        let entry = providers.iter().find(|p| p["instanceId"] == instance.as_str());
        if let Some(entry) = entry.filter(|_| logic::shows_instance_badge(&instance, providers, &config.map_or(Value::Null, |c| c["settings"]["providerInstances"].clone()))) {
            label = format!("{label} · {}", entry["displayName"].as_str().unwrap_or(&instance));
        }
        rows = rows.child(detail(crate::chat::composer::provider_icon(t, driver, 12.0).shrink().opacity(0.6), label));
    }
    if let Some(raw) = raw {
        let earlier = logic::handed_off_from(raw, &instance, providers);
        if !earlier.is_empty() {
            rows = rows.child(detail(icon(&i::ARROW_RIGHT_LEFT, 12.0).color(t.c.muted_foreground).shrink(), format!("Handed off from {}", earlier.join(", "))));
        }
    }
    let terminals = crate::panel::terminal::running(s, id);
    if terminals > 0 {
        let label = format!("{terminals} terminal {} running", if terminals == 1 { "process" } else { "processes" });
        rows = rows.child(detail(icon(&i::TERMINAL, 12.0).color(if t.dark { tw::TEAL_300.alpha_mul(0.9) } else { tw::TEAL_600 }).shrink(), label));
    }
    let runtime = raw.map_or(&Value::Null, |v| &v["runtime"]);
    if runtime["lastError"].as_str().is_some_and(|e| !e.is_empty()) {
        rows = rows.child(if runtime["lastErrorClass"] == "usage_limit" {
            warn(&i::CIRCLE_ALERT, "Usage limit reached", t.sb.warning_foreground)
        } else {
            warn(&i::CIRCLE_ALERT, "Error occurred", t.c.destructive)
        });
    }
    let mut body = col().max_w(346.0).padding(13.0).gap(8.0)
        .child(text(th.title.clone()).font(theme::XS_MEDIUM.lh(15.0)).color(t.c.foreground).truncate())
        .child(rows);
    // `ThreadPullRequestsMiniList`, once the row's server config has loaded.
    let lines = raw.filter(|_| config.is_some()).map(|v| logic::pr_lines(v["pullRequests"].as_array().map(Vec::as_slice).unwrap_or(&[]))).unwrap_or_default();
    if !lines.is_empty() {
        let mut list = col().gap(4.0).pt(8.0).pl(2.0);
        for line in lines {
            let (glyph, tone) = pr_glyph(t, line.state.as_deref());
            let mut entry = row().gap(8.0).center_y().min_w(0.0).pl(line.depth.min(3) as f32 * 12.0)
                .child(icon(glyph, 12.0).color(tone).shrink())
                .child(text(format!("#{}", line.number)).font(theme::MONO_XS.features("'tnum' 1")).color(t.c.muted_foreground).shrink())
                .child(text(line.title).font(theme::TEXT_XS).color(t.c.foreground.alpha_mul(0.75)).truncate().shrink());
            if let Some((kind, size)) = line.stack {
                entry = entry.child(spacer()).child(text(format!("{} · {size}", if kind == "native" { "stack" } else { "chain" })).font(theme::TEXT_2XS).color(t.c.muted_foreground).shrink());
            }
            list = list.child(entry);
        }
        body = body.child(el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.6))).child(list);
    }
    let surface = crate::kit::menu::glass(body.key("sb-card"), &k, false).radius(6.0);
    overlays.push(crate::kit::motion::popup(rune_kit::popover::anchored(&k, surface, &format!("sb-row-{id}"), rune_kit::Placement::RightStart, 4.0)));
}

fn click(s: &mut App, id: &str, mods: rune::Mods) {
    let ordered = if mods.shift { Model::build(s).ordered_ids() } else { vec![] };
    let ui = &mut s.ui.shell.sidebar;
    if !logic::select_click(&mut ui.selected, &mut ui.anchor, &ordered, id, mods.cmd, mods.shift) {
        super::open_thread(s, id);
    }
}

/// Source-over in sRGB, as the browser composites (colours are stored linear).
fn over_srgb(top: Color, bottom: Color) -> Color {
    let enc = |v: f32| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    let dec = |v: f32| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let mix = |a: f32, b: f32| dec(enc(a) * top.a + enc(b) * (1.0 - top.a));
    Color { r: mix(top.r, bottom.r), g: mix(top.g, bottom.g), b: mix(top.b, bottom.b), a: 1.0 }
}

/// The row surface: route row filled, selected rows tinted, hover lifts the rest.
/// `useThreadHasUnsentDraft`, except on the open thread: its composer holds content.
fn unsent_draft(s: &App, model: &Model, th: &Thread) -> bool {
    model.route.as_deref() != Some(th.id.as_str()) && s.ui.chat.composer.drafts.get(&th.id).is_some_and(crate::chat::composer::has_user_content)
}

fn draft_pen(t: &T) -> El {
    icon(&i::SQUARE_PEN, 12.0).color(t.sb.warning_foreground).shrink().help("Unsent draft")
}

/// The row surface; an unsent draft tints an idle row (`draftSurfaceClassName`).
fn row_surface(e: El, t: &T, active: bool, selected: bool, hovered: bool, dragging: bool, draft: bool) -> El {
    if draft && !active && !selected && !dragging {
        return surface(e, t, false, false, false, false).fill(t.sb.warning.alpha_mul(if hovered { 0.08 } else { 0.04 }));
    }
    surface(e, t, active, selected, hovered, dragging)
}

fn surface(e: El, t: &T, active: bool, selected: bool, hovered: bool, dragging: bool) -> El {
    let e = e.radius(radius::MD).clip_rounded(radius::MD).press(t.sb.sidebar_row_active.alpha_mul(0.5));
    if dragging {
        // `bg-sidebar` under the row tint: the lifted card must hide what it passes over.
        let fill = over_srgb(t.sb.sidebar_row_active, t.sb.sidebar);
        e.fill(fill).shadow(10.0, 15.0, Color::BLACK.alpha(0.1)).shadow(4.0, 6.0, Color::BLACK.alpha(0.1))
    } else if active {
        let e = e.fill(t.sb.sidebar_row_active);
        if t.dark { e } else { e.border(1.0, t.sb.sidebar_border.alpha_mul(0.7)) }
    } else if selected {
        let e = e.fill(t.sb.sidebar_row_selected);
        if t.dark { e } else { e.border(1.0, t.sb.sidebar_border.alpha_mul(0.7)) }
    } else if hovered {
        e.fill(t.sb.sidebar_row_hover)
    } else {
        e
    }
}

/// The row title, or ThreadRenameInput while it is being renamed: Enter commits, Escape cancels.
fn title(s: &App, th: &Thread, t: &T, font: rune::TextStyle, color: rune::Color) -> El {
    let Some((_, edit)) = s.ui.shell.sidebar.rename.as_ref().filter(|(id, _)| *id == th.id) else {
        // Web dims the title while the server regenerates it.
        let color = if th.title_regenerating { color.alpha_mul(0.55) } else { color };
        let title = text(th.title.clone()).font(font).color(color).truncate().grow(1.0).shrink();
        if !th.title_regenerating {
            return title;
        }
        // Web's screen-reader-only "Regenerating title" status beside the dimmed title.
        return row().grow(1.0).shrink().min_w(0.0).center_y().child(title).child(el().role("status").label("Regenerating title").size(0.0, 0.0).absolute(0.0, 0.0));
    };
    rune::text_input(edit, theme::SM_MEDIUM)
        .key("sb-rename")
        .label("Thread title")
        .single_line()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .px(4.0)
        .radius(theme::radius::SM)
        .fill(t.c.card)
        .border(1.0, t.c.foreground)
        .color(t.c.card_foreground)
        .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
        .on_edit(|s: &mut App| &mut s.ui.shell.sidebar.rename.get_or_insert_with(|| (String::new(), rune::TextEdit::default())).1)
        .on_submit(|s: &mut App, _| super::commit_rename(s))
        .on_input_key(|s: &mut App, e, _| {
            if e.key == rune::Key::Escape {
                s.ui.shell.sidebar.rename = None;
                return true;
            }
            false
        })
}

fn card(s: &App, model: &Model, th: &Thread, t: &T, rc: &RowCtx) -> El {
    let ui = &s.ui.shell.sidebar;
    let active = model.route.as_deref() == Some(th.id.as_str());
    let selected = ui.selected.contains(&th.id);
    let hovered = rc.hovered && rc.dragging.is_none();
    let status = logic::status(th);
    let (unread, woke) = (th.unread(), th.woke(model.now));
    let receded = logic::recedes(status, unread, woke, active, selected);
    let row_text = if receded && !hovered { t.sb.sidebar_muted_foreground.alpha_mul(0.75) } else { t.sb.sidebar_foreground };
    let title_color = if receded && !hovered {
        t.sb.foreground.alpha_mul(0.75)
    } else if status == Status::Failed && !unread && !woke {
        t.sb.foreground.alpha_mul(0.95)
    } else {
        t.sb.foreground
    };

    let draft = unsent_draft(s, model, th);
    let mut line1 = row().h(20.0).gap(6.0).center_y();
    if draft {
        line1 = line1.child(draft_pen(t));
    }
    line1 = line1.child(super::favicon::mark(s, t, &th.project_id, model.project(th), false, 16.0));
    if th.pinned {
        line1 = line1.child(unpin_button(s, t, th));
    }
    line1 = line1.child(text(model.project(th).to_string()).font(theme::TEXT_XS).color(t.sb.secondary_label).truncate().grow(1.0).shrink());
    if let Some((_, verb)) = rc.dragging {
        if let Some(v) = verb {
            line1 = line1.child(verb_badge(t, v));
        }
    } else {
        let rest = match top_status(t, model, th, status) {
            Some((glyph, label, color)) => {
                woke_button(row().gap(4.0).center_y().child(icon(glyph, 16.0).color(color)).child(text(label).font(theme::XS_MEDIUM).color(color)), model, th)
            }
            None => row().child(text(logic::relative_label(th.card_time(), model.now)).font(theme::TEXT_XS.features("'tnum' 1")).color(t.sb.secondary_label)),
        };
        let rest = match &rc.jump {
            Some(label) => crate::kit::kbd(label, t),
            None => rest,
        };
        let mut slot = row().ml(4.0).h(20.0).min_w(32.0).justify_end().center_y().shrink().child(rest.opacity(if hovered && rc.jump.is_none() { 0.0 } else { 1.0 }));
        if hovered {
            let mut actions = row().h_full();
            if draft {
                let id = th.id.clone();
                actions = actions.child(named(hover_action(t, format!("sb-discard-{}", th.id), &i::X, 14.0, None, 6.0), "Discard draft", true).on_press(move |s: &mut App| super::drafts::discard(s, &id)));
            }
            // `showSnoozeButton`: operate access, a loaded config, and a thread that can snooze.
            let supported = super::config_of(s, th).is_some();
            if supported && th.can_snooze(model.now) && super::can_operate(s, &[th]) {
                let id = th.id.clone();
                actions = actions.child(named(hover_action(t, format!("sb-snooze-{}", th.id), &i::CLOCK, 12.0, None, 6.0), "Snooze thread", true).on_press_tx(move |s: &mut App, tx: &mut Tx| {
                    let _ = tx;
                    if let Some(m) = Model::build(s).thread(&id).map(|_| super::menu::Menu::snooze_for(id.clone())) {
                        s.ui.shell.sidebar.menu = Some(m);
                    }
                }));
            }
            // `settlementSupported`: the row's server config is in.
            if supported {
                let id = th.id.clone();
                actions = actions.child(named(hover_action(t, format!("sb-settle-{}", th.id), &i::CHECK, 14.0, Some("Settle"), 6.0), "Settle thread", true).on_press(move |s: &mut App| super::checked(s, &id, super::settle)));
            }
            slot = slot.child(actions.pin(None, Some(0.0), Some(-4.0), Some(0.0)));
        }
        line1 = line1.child(slot);
    }

    let provider = provider_icon(t, model, th, row_text);
    let mut line2 = row().mt(4.0).gap(6.0).center_y().child(title(s, th, t, if receded { theme::TEXT_SM } else { theme::SM_MEDIUM }, title_color));
    let mut body = col().px(10.0).py(8.0).child(line1);
    // The meta line holds the branch and PR badge; with neither, its trailing icons join the title.
    match (&th.branch, &th.pr) {
        (branch, pr) if branch.is_some() || pr.is_some() => {
            body = body.child(line2);
            let mut meta = row().mt(2.0).gap(6.0).center_y();
            if let Some(branch) = branch {
                // `ThreadWorktreeIndicator`: a worktree thread marks its branch.
                if let Some(tip) = th.worktree.as_deref().and_then(|w| crate::chat::details::cleanup::worktree_tip(w, branch)) {
                    meta = meta.child(icon(&i::FOLDER_GIT_2, 14.0).color(t.sb.icon_muted).shrink().label(tip.clone()).help(tip));
                }
                meta = meta.child(text(branch.clone()).font(theme::TEXT_XS).color(t.sb.secondary_label).truncate().grow(1.0).shrink());
            } else {
                meta = meta.child(spacer());
            }
            if let Some(pr) = pr {
                meta = meta.child(pr_badge(t, &th.id, pr));
            }
            if let Some(p) = provider {
                meta = meta.child(p);
            }
            body = body.child(meta);
        }
        _ => {
            if let Some(p) = provider {
                line2 = line2.child(p);
            }
            body = body.child(line2);
        }
    }
    let file_over = ui.drop_over.as_deref() == Some(th.id.as_str());
    let mut e = super::drop_ring(row_surface(body.w_full(), t, active, selected, hovered || file_over, rc.dragging.is_some(), draft), t, file_over);
    if receded && status == Status::Working && !hovered {
        e = e.opacity(0.7);
    }
    let over = rc.over.map(str::to_string);
    place(card_trigger(el().key(format!("sb-li-{}", th.id)).w_full().py(2.0), &th.id).child(interactive(e, t, th, rc.section, over)), rc)
}

/// The pin glyph is an "Unpin thread" button, showing PIN_OFF only while the glyph itself is hovered.
fn unpin_button(s: &App, t: &T, th: &Thread) -> El {
    if !super::can_operate(s, &[th]) {
        return icon(&i::PIN, 12.0).color(t.sb.muted_foreground.alpha_mul(0.65)).shrink();
    }
    let on = s.ui.shell.sidebar.pin_hover.as_deref() == Some(th.id.as_str());
    let glyph = icon(if on { &i::PIN_OFF } else { &i::PIN }, 12.0).color(if on { t.sb.foreground } else { t.sb.muted_foreground.alpha_mul(0.65) }).shrink();
    let (id, hid) = (th.id.clone(), th.id.clone());
    glyph
        .key(format!("sb-unpin-{}", th.id))
        .role("button")
        .label("Unpin thread")
        .help("Unpin thread")
        .cursor(Cursor::Pointer)
        .on_hover_change(move |s: &mut App, inside, _: &mut Tx| {
            let ui = &mut s.ui.shell.sidebar;
            if inside {
                ui.pin_hover = Some(hid.clone());
            } else if ui.pin_hover.as_deref() == Some(hid.as_str()) {
                ui.pin_hover = None;
            }
        })
        .on_press(move |s: &mut App| super::checked(s, &id, super::unpin))
}

/// "Woke" is a button that acknowledges the wake (`handleAcknowledgeWokeClick`); other statuses
/// stay labels.
fn woke_button(e: El, model: &Model, th: &Thread) -> El {
    let shown = logic::status(th) == Status::Ready && th.woke(model.now);
    let Some(at) = shown.then(|| th.woke_at(model.now)).flatten() else { return e };
    let id = th.id.clone();
    e.key(format!("sb-woke-{}", th.id)).role("button").label("Dismiss Woke notification").cursor(Cursor::Pointer).on_press(move |s: &mut App| super::acknowledge_woke(s, &id, at))
}

/// A pull request state's glyph and tone (`resolvePullRequestState` presentation).
pub(crate) fn pr_glyph(t: &T, state: Option<&str>) -> (&'static rune::Icon, Color) {
    let dark = t.dark;
    match state {
        Some("draft") => (&i::GIT_PULL_REQUEST_DRAFT, if dark { tw::ZINC_400.alpha_mul(0.8) } else { tw::ZINC_500 }),
        Some("merged") => (&i::GIT_MERGE, if dark { tw::VIOLET_300.alpha_mul(0.9) } else { tw::VIOLET_600 }),
        Some("closed") => (&i::GIT_PULL_REQUEST_CLOSED, if dark { tw::RED_300.alpha_mul(0.9) } else { tw::RED_600 }),
        Some("open") => (&i::GIT_PULL_REQUEST_ARROW, if dark { tw::EMERALD_300.alpha_mul(0.9) } else { tw::EMERALD_600 }),
        _ => (&i::GIT_PULL_REQUEST_ARROW, t.sb.muted_foreground),
    }
}

/// `PullRequestBadge`: the state glyph in its tone, then the number, "+N" or a stack's layer count.
fn pr_badge(t: &T, thread: &str, pr: &logic::PrBadge) -> El {
    let (glyph, tone) = pr_glyph(t, Some(pr.state));
    let glyph = if pr.stack { &i::LAYERS } else { glyph };
    let (id, url, list) = (thread.to_string(), pr.url.clone(), pr.opens_list);
    row()
        .key(format!("sb-pr-{thread}"))
        .gap(4.0)
        .center_y()
        .shrink()
        .cursor(Cursor::Pointer)
        .child(icon(glyph, 12.0).color(tone))
        .child(text(pr.text.clone()).font(theme::TEXT_XS.features("'tnum' 1")).color(t.sb.secondary_label))
        .on_press_tx(move |s: &mut App, tx: &mut Tx| match (&url, list) {
            (Some(url), false) => crate::panel::pull_requests::open_link(s, tx, url),
            _ => {
                super::open_thread(s, &id);
                crate::shell::palette::actions::show_pull_requests(s);
            }
        })
}

fn wake_label(at: i64, now: i64, zone: crate::data::Zone) -> String {
    let (at, now) = (zone.wall(at), zone.wall(now));
    let day = |ms: i64| ms.div_euclid(86_400_000);
    let mins = at.rem_euclid(86_400_000) / 60_000;
    let (h, m) = (mins / 60, mins % 60);
    let clock = match (h % 12, m) {
        (0, 0) => format!("12 {}", if h < 12 { "AM" } else { "PM" }),
        (hh, 0) => format!("{hh} {}", if h < 12 { "AM" } else { "PM" }),
        (hh, mm) => format!("{}:{mm:02} {}", if hh == 0 { 12 } else { hh }, if h < 12 { "AM" } else { "PM" }),
    };
    if day(at) == day(now) {
        clock
    } else {
        const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
        format!("{} {clock}", DAYS[day(at).rem_euclid(7) as usize])
    }
}

fn slim(s: &App, model: &Model, th: &Thread, t: &T, rc: &RowCtx) -> El {
    let ui = &s.ui.shell.sidebar;
    let active = model.route.as_deref() == Some(th.id.as_str());
    let selected = ui.selected.contains(&th.id);
    let hovered = rc.hovered && rc.dragging.is_none();
    let status = logic::status(th);
    let (unread, woke) = (th.unread(), th.woke(model.now));
    let receded = logic::recedes(status, unread, woke, active, selected);
    let settled = rc.section == Section::Settled;
    let title_color = if rc.folder {
        if receded && !hovered { t.sb.foreground.alpha_mul(0.75) } else { t.sb.foreground }
    } else if hovered || active || woke || matches!(status, Status::Input | Status::Request) {
        t.sb.foreground
    } else if settled || receded {
        t.sb.secondary_label
    } else if unread {
        t.sb.muted_foreground
    } else {
        t.sb.secondary_label.alpha_mul(0.7)
    };
    // `boringSidebarMultilineRows`: a folder row moves its branch and PR onto a second line, and
    // without them its remote and provider icons onto the title line.
    let two_line = rc.folder && crate::settings::value(s, "boringSidebarMultilineRows") == true;
    let meta = two_line.then(|| Meta::of(s, th)).flatten();
    let mut r = if two_line { row().h(24.0).gap(10.0).center_y() } else { row().h(36.0).px(10.0).gap(10.0).center_y() };
    let draft = unsent_draft(s, model, th);
    r = if rc.folder {
        if two_line { r } else { r.pl(36.0) }
    } else {
        r.child(super::favicon::mark(s, t, &th.project_id, model.project(th), !(hovered || (active && !settled)), 16.0))
    };
    if draft {
        r = r.child(draft_pen(t));
    }
    r = if rc.folder {
        r.child(title(s, th, t, if receded && !hovered { theme::TEXT_SM } else { theme::SM_MEDIUM }, title_color))
    } else {
        r.child(title(s, th, t, theme::TEXT_SM, title_color))
    };
    if two_line && meta.is_none() {
        r = r.child(trailing_icons(s, t, model, th, false));
    }
    if th.pinned {
        r = r.child(unpin_button(s, t, th));
    }
    if let Some(badge) = super::pressure::thread_icon(s, t, super::env_key(s, th), &th.id) {
        r = r.child(badge);
    }
    if !two_line && crate::panel::terminal::running(s, &th.id) > 0 {
        r = r.child(terminal_glyph(t));
    }
    if let Some((_, verb)) = rc.dragging {
        if let Some(v) = verb {
            r = r.child(verb_badge(t, v));
        }
    } else {
        let rest = if rc.section == Section::Snoozed {
            let at = th.snoozed_until.unwrap_or(model.now);
            row().gap(4.0).center_y().child(icon(&i::ALARM_CLOCK, 12.0).color(t.sb.info_foreground)).child(text(wake_label(at, model.now, crate::data::Zone::Local)).font(theme::TEXT_XS).color(t.sb.info_foreground))
        } else if let Some((glyph, label, color)) = top_status(t, model, th, status).filter(|_| rc.folder) {
            woke_button(row().gap(4.0).center_y().child(icon(glyph, 16.0).color(color)).child(text(label).font(theme::XS_MEDIUM).color(color)), model, th)
        } else {
            let at = if settled { th.settled_time() } else { th.card_time() };
            row().child(text(logic::relative_label(at, model.now)).font(theme::TEXT_XS.features("'tnum' 1")).color(t.sb.secondary_label))
        };
        let rest = match &rc.jump {
            Some(label) => crate::kit::kbd(label, t),
            None => rest,
        };
        let mut slot = row().ml(4.0).h(24.0).min_w(32.0).justify_end().center_y().shrink().child(rest.opacity(if hovered && !woke && rc.jump.is_none() { 0.0 } else { 1.0 }));
        // Wake, Un-settle and Settle wait for the row's server config (`snoozeSupported`,
        // `settlementSupported`); only Wake has no tooltip.
        if hovered && super::config_of(s, th).is_some() {
            let id = th.id.clone();
            let action = match rc.section {
                Section::Snoozed => named(hover_action(t, format!("sb-wake-{}", th.id), &i::ALARM_CLOCK_OFF, 12.0, None, 6.0), "Wake thread now", false).on_press(move |s: &mut App| super::checked(s, &id, super::unsnooze)),
                Section::Settled => named(hover_action(t, format!("sb-unsettle-{}", th.id), &i::UNDO_2, 14.0, None, 6.0), "Un-settle thread", true).on_press(move |s: &mut App| super::checked(s, &id, super::unsettle)),
                _ => named(hover_action(t, format!("sb-settle-{}", th.id), &i::CHECK, 12.0, None, 8.0), "Settle thread", true).on_press(move |s: &mut App| super::checked(s, &id, super::settle)),
            };
            slot = slot.child(action.pin(None, Some(0.0), Some(-4.0), Some(0.0)));
        }
        r = r.child(slot);
    }
    let body = match meta {
        Some(meta) => col().px(10.0).py(6.0).pl(36.0).child(r.w_full()).child(meta_line(s, t, model, th, meta)),
        None if two_line => col().px(10.0).py(6.0).pl(36.0).child(r.w_full()),
        None => r,
    };
    let file_over = ui.drop_over.as_deref() == Some(th.id.as_str());
    let e = super::drop_ring(row_surface(body.w_full(), t, active, selected, hovered || file_over, rc.dragging.is_some(), draft), t, file_over);
    let over = rc.over.map(str::to_string);
    place(card_trigger(el().key(format!("sb-li-{}", th.id)).w_full(), &th.id).child(interactive(e, t, th, rc.section, over)), rc)
}

/// What a two-line folder row's second line shows; `None` when only its trailing icons would.
#[derive(Debug, PartialEq)]
struct Meta {
    /// The machine a scratch thread runs on, named when projects span environments.
    machine: Option<String>,
    terminals: bool,
}

impl Meta {
    fn of(s: &App, th: &Thread) -> Option<Meta> {
        let key = super::env_key(s, th);
        let scratch = || {
            let project = s.state().projects.iter().find(|p| crate::data::s(p, "id") == th.project_id);
            project.is_some_and(|p| super::folders::Grouping::read(s).is_scratch(p))
        };
        let machine = (th.branch.is_none() && crate::env::spans(s) && scratch()).then(|| crate::env::label(s, key));
        let terminals = crate::panel::terminal::running(s, &th.id) > 0;
        // `latestRunDiff` has no source yet, so the web shows no diff counts either.
        (th.branch.is_some() || machine.is_some() || th.pr.is_some() || terminals).then_some(Meta { machine, terminals })
    }
}

fn terminal_glyph(t: &T) -> El {
    icon(&i::TERMINAL, 12.0).color(if t.dark { tw::TEAL_300.alpha_mul(0.9) } else { tw::TEAL_600 }).shrink().help("Terminal process running")
}

/// The remote machine (unless the meta line names it) and the provider.
fn trailing_icons(s: &App, t: &T, model: &Model, th: &Thread, named: bool) -> El {
    let key = super::env_key(s, th);
    let mut out = row().gap(4.0).center_y().shrink();
    if key != s.ui.env.active && !named {
        out = out.child(icon(crate::settings::env_machine_icon(s, key), 14.0).color(t.sb.sidebar_muted_foreground.alpha_mul(0.7)));
    }
    if let Some(p) = provider_icon(t, model, th, t.sb.secondary_label) {
        out = out.child(p);
    }
    out
}

/// The two-line folder row's second line: worktree branch or scratch machine, terminals, PR
/// badge, then the remote machine and provider.
fn meta_line(s: &App, t: &T, model: &Model, th: &Thread, m: Meta) -> El {
    let mut meta = row().mt(2.0).h(16.0).gap(6.0).center_y();
    if let Some(branch) = &th.branch {
        if let Some(tip) = th.worktree.as_deref().and_then(|w| crate::chat::details::cleanup::worktree_tip(w, branch)) {
            meta = meta.child(icon(&i::FOLDER_GIT_2, 14.0).color(t.sb.icon_muted).shrink().label(tip.clone()).help(tip));
        }
        meta = meta.child(text(branch.clone()).font(theme::TEXT_XS).color(t.sb.secondary_label).truncate().grow(1.0).shrink());
    } else if let Some(machine) = m.machine.clone() {
        meta = meta
            .child(icon(crate::settings::env_machine_icon(s, super::env_key(s, th)), 12.0).color(t.sb.secondary_label).shrink())
            .child(text(machine).font(theme::TEXT_XS).color(t.sb.secondary_label).truncate().grow(1.0).shrink());
    } else {
        meta = meta.child(spacer());
    }
    if m.terminals {
        meta = meta.child(terminal_glyph(t));
    }
    if let Some(pr) = &th.pr {
        meta = meta.child(pr_badge(t, &th.id, pr));
    }
    meta.child(trailing_icons(s, t, model, th, m.machine.is_some()))
}

/// `SidebarDragBoundary` hysteresis: crossing between Pinned and Active waits until the row
/// passes the Active label (above its bottom for Pinned, below its top for Active).
fn sticky(next: Option<logic::DropTarget>, prev: Option<logic::DropTarget>, center: Option<f32>, label: Option<(f32, f32)>) -> Option<logic::DropTarget> {
    match (next, prev) {
        (Some(next), Some(prev)) if matches!((prev.section, next.section), (Section::Pinned, Section::Active) | (Section::Active, Section::Pinned)) => {
            let crossed = match (center, label) {
                (Some(c), Some((top, bottom))) => if next.section == Section::Pinned { c < bottom } else { c > top },
                _ => true,
            };
            Some(if crossed { next } else { prev })
        }
        (next, _) => next,
    }
}

fn marker_key(m: Marker) -> String {
    format!("sb-marker-{}", m.name())
}

fn item_key(it: &Item) -> String {
    match it {
        Item::Thread { key, .. } => format!("sb-li-{key}"),
        Item::Marker(m) => marker_key(*m),
    }
}

/// dnd-kit's `closestCenter` over last frame's layout: the item whose centre is nearest the
/// dragged row's centre, moved by the pointer.
fn drag_over(cx: &Cx<App>, items: &[Item], drag: &Dragging) -> Option<String> {
    let rect = cx.layout(&format!("sb-li-{}", drag.key))?;
    let center = rect[1] + rect[3] / 2.0 + drag.dy;
    items
        .iter()
        .filter_map(|it| cx.layout(&item_key(it)).map(|r| (it.id(), (r[1] + r[3] / 2.0 - center).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id)
}

/// Height the Pinned / Active boundary labels open while dragging (`SIDEBAR_DRAG_LABEL_HEIGHT`).
const LABEL_H: f32 = 24.0;

fn is_shelf_header(it: Option<&Item>) -> bool {
    matches!(it, Some(Item::Marker(Marker::WorkingHeader | Marker::SnoozedHeader | Marker::SettledHeader)))
}

pub struct Projection<'a> {
    pub items: &'a [Item],
    /// Each item's layout rect (`[x, y, w, h]`), as dnd-kit measures droppables.
    pub rects: &'a [Option<[f32; 4]>],
    pub active: usize,
    pub target: &'a logic::DropTarget,
    pub settled_order: &'a [String],
    pub active_order: Option<&'a [String]>,
    pub settled_expanded: bool,
    pub route: Option<&'a str>,
    pub snoozed_count: usize,
}

/// `createSidebarSortingStrategy`: lays the list out as it would be after the drop, opening the
/// boundary labels and placeholders, and returns each item's offset (`None` hides it).
pub fn project(p: &Projection) -> Vec<Option<f32>> {
    let (items, rects) = (p.items, p.rects);
    let mut result = vec![None; items.len()];
    let (Item::Thread { key: active_key, section: active_section }, Some(first)) = (&items[p.active], rects.first().copied().flatten()) else {
        return vec![Some(0.0); items.len()];
    };
    let mut groups: [Vec<String>; 5] = Default::default();
    let gi = |s: Section| s as usize;
    let (mut card_h, mut slim_h, mut header_scale) = (None, None, None);
    for (n, it) in items.iter().enumerate() {
        match it {
            Item::Marker(_) => {
                if is_shelf_header(Some(it)) && let Some(r) = rects[n] {
                    header_scale.get_or_insert(r[3] / 32.0);
                }
            }
            Item::Thread { key, section } => {
                let h = rects[n].map(|r| r[3]);
                if matches!(section, Section::Pinned | Section::Active | Section::Working) {
                    card_h = card_h.or(h);
                } else {
                    slim_h = slim_h.or(h);
                }
                if key != active_key {
                    groups[gi(*section)].push(key.clone());
                }
            }
        }
    }
    let scale = slim_h.map(|h| h / 36.0).or(header_scale).unwrap_or(card_h.unwrap_or(82.0) / 82.0);
    let card_h = card_h.unwrap_or(82.0 * scale);
    let slim_h = slim_h.unwrap_or(36.0 * scale);
    let label_h = LABEL_H * scale;
    let section = p.target.section;
    let order: &[String] = match section {
        Section::Pinned => &p.target.pinned_order,
        Section::Settled => p.settled_order,
        _ => p.active_order.unwrap_or(&p.target.active_order),
    };
    let rank = |k: &str| order.iter().position(|x| x == k).unwrap_or(usize::MAX);
    let r = rank(active_key);
    let group = &mut groups[gi(section)];
    let at = group.iter().position(|k| rank(k) > r).unwrap_or(group.len());
    group.insert(at, active_key.clone());
    let mut settled: Vec<String> = if p.settled_order.is_empty() { groups[gi(Section::Settled)].clone() } else { p.settled_order.to_vec() };
    settled.retain(|k| k != active_key || section == Section::Settled);
    let mut visible = if p.settled_expanded { settled.clone() } else { Vec::new() };
    if let Some(route) = p.route
        && settled.iter().any(|k| k == route)
        && !visible.iter().any(|k| k == route)
    {
        visible.push(route.to_string());
    }
    groups[gi(Section::Settled)] = visible;

    let has = |m: Marker| items.iter().any(|it| *it == Item::Marker(m));
    let mut projected: Vec<Item> = vec![Item::Marker(Marker::PinnedHeader)];
    let rows = |keys: &[String], section| keys.iter().map(move |k| Item::Thread { key: k.clone(), section }).collect::<Vec<_>>();
    projected.extend(rows(&groups[gi(Section::Pinned)], Section::Pinned));
    projected.push(Item::Marker(Marker::PinnedDivider));
    if groups[gi(Section::Active)].is_empty() {
        projected.push(Item::Marker(Marker::ActivePlaceholder));
    } else {
        projected.extend(rows(&groups[gi(Section::Active)], Section::Active));
    }
    if has(Marker::WorkingHeader) {
        projected.push(Item::Marker(Marker::WorkingHeader));
        projected.extend(rows(&groups[gi(Section::Working)], Section::Working));
    }
    if !groups[gi(Section::Snoozed)].is_empty() || ((*active_section != Section::Snoozed || p.snoozed_count > 1) && has(Marker::SnoozedHeader)) {
        projected.push(Item::Marker(Marker::SnoozedHeader));
        projected.extend(rows(&groups[gi(Section::Snoozed)], Section::Snoozed));
    }
    projected.push(Item::Marker(Marker::SettledHeader));
    if groups[gi(Section::Settled)].is_empty() {
        projected.push(Item::Marker(Marker::SettledPlaceholder));
    } else {
        projected.extend(rows(&groups[gi(Section::Settled)], Section::Settled));
    }

    let index = |it: &Item| items.iter().position(|x| x.id() == it.id());
    let heights: Vec<f32> = projected
        .iter()
        .map(|it| {
            let rect = index(it).and_then(|i| rects[i]);
            let fallback = match it {
                Item::Thread { section: Section::Pinned | Section::Active | Section::Working, .. } => card_h,
                _ => slim_h,
            };
            match it {
                Item::Marker(Marker::PinnedHeader | Marker::PinnedDivider) => label_h,
                Item::Marker(Marker::ActivePlaceholder | Marker::SettledPlaceholder) => slim_h,
                Item::Thread { key, .. } if key == active_key => fallback,
                _ => rect.map_or(fallback, |r| r[3]),
            }
        })
        .collect();
    let first_shelf = items.iter().position(|it| is_shelf_header(Some(it)));
    let shelf_space = match first_shelf.filter(|i| *i > 0).map(|i| (rects[i], rects[i - 1])) {
        Some((Some(shelf), Some(before))) if shelf[1] > before[1] + before[3] + 1.0 => {
            let last = rects.iter().rev().flatten().next().map_or(0.0, |r| r[1] + r[3]);
            (last - first[1] - heights.iter().map(|h| h + 1.0).sum::<f32>() + 1.0).max(0.0)
        }
        _ => 0.0,
    };
    let mut space = shelf_space;
    let mut top = first[1];
    for (n, it) in projected.iter().enumerate() {
        if is_shelf_header(Some(it)) {
            top += space;
            space = 0.0;
        }
        if let Some(i) = index(it)
            && let Some(r) = rects[i]
        {
            result[i] = Some(top - r[1]);
        }
        top += heights[n] + 1.0;
    }
    result[p.active] = Some(0.0);
    result
}

/// The thread list (`SidebarThreadList`): markers, rows and shelves, sliding rows aside under a
/// drag as dnd-kit's vertical sorting strategy does.
pub fn list(s: &App, cx: &mut Cx<App>, model: &Model, t: &T) -> El {
    let ui = &s.ui.shell.sidebar;
    let items = model.items(ui);
    let jumps = super::jump_labels(s, model);
    let width = super::width(s, cx);
    if let Some(h) = &ui.hover {
        ui.hover_rect.set(cx.layout(&format!("sb-row-{h}")).map(|r| [r[0], r[1], r[2], r[3]]));
    }
    let list_y = cx.layout("sb-list").map_or(0.0, |r| r[1]);
    ui.list_y.set(list_y);
    // A context drag leaves the rows in place; a reorder keeps the row under the pointer as
    // the list scrolls.
    let reorder = ui.drag.as_ref().filter(|d| !d.context).map(|d| Dragging { dy: d.dy + d.scroll.map_or(0.0, |y0| y0 - list_y), ..d.clone() });
    let drag = reorder.as_ref();
    ui.drag_edge.set(match (drag, cx.layout("sb-scroll")) {
        (Some(d), Some(v)) if d.scroll.is_some() && d.at.1 < v[1] + v[3] * 0.2 => -1,
        (Some(d), Some(v)) if d.scroll.is_some() && d.at.1 > v[1] + v[3] * 0.8 => 1,
        _ => 0,
    });
    let over = drag.and_then(|d| drag_over(cx, &items, d));
    // The drag handler reads it from here, so a row built before the drag moved still follows.
    *ui.drag_over.borrow_mut() = over.clone();
    let target = drag.zip(over.as_deref()).and_then(|(d, o)| logic::drop_target(&items, &d.key, o));
    let center = drag.and_then(|d| cx.layout(&format!("sb-li-{}", d.key)).map(|r| r[1] + r[3] / 2.0 + d.dy));
    let target = sticky(target, ui.drag_target.borrow().clone(), center, cx.layout(&marker_key(Marker::PinnedDivider)).map(|r| (r[1], r[1] + r[3])));
    *ui.drag_target.borrow_mut() = target.clone();
    let target_section = target.as_ref().map(|t| t.section);
    let verb = drag.and_then(|d| logic::drop_verb(d.section, target_section));
    let s_ = &model.sections;
    let shifts = match (drag, target.as_ref()) {
        (Some(d), Some(target)) => {
            let rects: Vec<_> = items.iter().map(|it| cx.layout(&item_key(it))).collect();
            let ids = |rows: &[usize]| rows.iter().map(|i| model.threads[*i].id.clone()).collect::<Vec<String>>();
            // The dropped row takes "now" as its settle / inbox-return time, so it leads.
            let lead = |rows: &[usize], from: Section| {
                let mut ids = ids(rows);
                if d.section != from {
                    ids.retain(|k| *k != d.key);
                    ids.insert(0, d.key.clone());
                }
                ids
            };
            let settled_order = lead(&s_.settled, Section::Settled);
            let active_order = model.working_shelf.then(|| lead(&s_.active, Section::Active));
            items.iter().position(|it| it.id() == d.key).map(|active| {
                project(&Projection {
                    items: &items,
                    rects: &rects,
                    active,
                    target,
                    settled_order: &settled_order,
                    active_order: active_order.as_deref(),
                    settled_expanded: ui.expanded.contains(&Shelf::Settled),
                    route: model.route.as_deref(),
                    snoozed_count: s_.snoozed.len(),
                })
            })
        }
        _ => None,
    };
    // `restrictBelowSidebarLabel`: the row stops under the Pinned label.
    let min_dy = drag.and_then(|d| Some(cx.layout(&marker_key(Marker::PinnedHeader))?[1] + LABEL_H - cx.layout(&format!("sb-li-{}", d.key))?[1]));
    let viewport = cx.layout("sb-scroll").map_or(0.0, |r| r[3]);

    let s_all = &model.sections;
    let nothing = [&s_all.pinned, &s_all.active, &s_all.working, &s_all.snoozed, &s_all.settled].iter().all(|v| v.is_empty());
    let drafts = super::drafts::view(s, t);
    if nothing && model.folders.is_empty() && !super::drafts::any_with_content(s) {
        let muted = t.sb.muted_foreground.alpha_mul(0.6);
        let mut empty = col().w_full().px(8.0).py(24.0).gap(8.0).center();
        if s.state().projects.is_empty() {
            let add = row()
                .key("sb-empty-add-project")
                .gap(6.0)
                .px(10.0)
                .py(4.0)
                .center_y()
                .radius(radius::MD)
                .border(1.0, t.sb.sidebar_border)
                .hover(t.sb.sidebar_row_hover)
                .cursor(Cursor::Pointer)
                .role("button")
                .label("Add project")
                .child(icon(&i::PLUS, 12.0).color(t.sb.sidebar_muted_foreground))
                .child(text("Add project").font(theme::weight(theme::TEXT_2XS, theme::MEDIUM)).color(t.sb.sidebar_muted_foreground))
                .on_press(crate::shell::palette::open_add_project);
            empty = empty.child(text("No projects yet").font(theme::TEXT_XS).color(muted)).child(add);
        } else {
            let (groups, _) = super::folders::group_of(s);
            let scoped: Vec<&super::folders::Group> = groups.iter().filter(|g| g.members.iter().any(|m| ui.project_scope.contains(m))).collect();
            let label = match scoped.as_slice() {
                [] => "No threads yet".to_string(),
                [one] => format!("No threads in {} yet", one.label),
                _ => "No threads in these projects yet".to_string(),
            };
            empty = empty.child(text(label).font(theme::TEXT_XS).color(muted));
        }
        return el().key("sb-scroll").w_full().grow(1.0).shrink().child(empty);
    }

    // `sidebarTree`: Up/Down, Home and End move focus between rows without opening them.
    let mut content = col().key("sb-list").role("list").label("Threads").focus_group().w_full().min_h(viewport).px(8.0).py(8.0);
    if let Some(drafts) = drafts {
        content = content.child(drafts);
    }
    let mut first = true;
    for (n, it) in items.iter().enumerate() {
        let shift = shifts.as_ref().map_or(Some(0.0), |v| v[n]);
        let marker_shift = shift.unwrap_or(0.0);
        let child = match it {
            Item::Thread { key, section } => {
                let Some(th) = model.thread(key) else { continue };
                let dragging = drag.filter(|d| &d.key == key).map(|d| (min_dy.map_or(d.dy, |m| d.dy.max(m)), verb));
                let rc = RowCtx { section: *section, hovered: ui.hover.as_deref() == Some(key.as_str()), dragging, over: over.as_deref(), shift, folder: false, jump: jumps.get(key.as_str()).cloned() };
                let e = if matches!(section, Section::Snoozed | Section::Settled) { slim(s, model, th, t, &rc) } else { card(s, model, th, t, &rc) };
                let e = if first { e } else { e.mt(1.0) };
                first = false;
                e
            }
            Item::Marker(m) => {
                let key = marker_key(*m);
                let base = |h: f32| el().key(key.clone()).w_full().h(h).offset(0.0, marker_shift);
                let dragging = drag.is_some();
                match m {
                    Marker::PinnedHeader | Marker::PinnedDivider => {
                        let (label, section) = if *m == Marker::PinnedHeader { ("Pinned", Section::Pinned) } else { ("Active", Section::Active) };
                        let e = base(0.0);
                        if dragging { e.child(chrome::boundary(t, label, target_section == Some(section), width)) } else { e }
                    }
                    Marker::ActivePlaceholder if !model.folders.is_empty() => {
                        let row_of = |i: usize| {
                            let th = &model.threads[i];
                            let rc = RowCtx { section: Section::Active, hovered: ui.hover.as_deref() == Some(th.id.as_str()), dragging: None, over: None, shift: Some(0.0), folder: true, jump: jumps.get(th.id.as_str()).cloned() };
                            slim(s, model, th, t, &rc).mt(1.0)
                        };
                        let e = el().key(key.clone()).w_full().child(super::folders::view(s, t, model, &row_of));
                        let e = if first { e } else { e.mt(8.0) };
                        first = false;
                        e
                    }
                    Marker::ActivePlaceholder | Marker::SettledPlaceholder => {
                        let (label, section, rows) =
                            if *m == Marker::ActivePlaceholder { ("Active", Section::Active, &s_.active) } else { ("Settled", Section::Settled, &s_.settled) };
                        let from_here = drag.is_some_and(|d| d.section == section);
                        let hint = dragging && (rows.is_empty() || (from_here && rows.len() == 1 && target_section.is_some_and(|ts| ts != section)));
                        let e = base(0.0);
                        if hint { e.child(chrome::placeholder(t, label, target_section == Some(section), width)) } else { e }
                    }
                    Marker::WorkingHeader | Marker::SnoozedHeader | Marker::SettledHeader => {
                        let (shelf, count) = match m {
                            Marker::WorkingHeader => (Shelf::Working, s_.working.len()),
                            Marker::SnoozedHeader => (Shelf::Snoozed, s_.snoozed.len()),
                            _ => (Shelf::Settled, s_.settled.len() + model.history.unloaded),
                        };
                        let auto = match shelf {
                            Shelf::Working => true,
                            Shelf::Snoozed => s_.working.is_empty(),
                            Shelf::Settled => s_.working.is_empty() && s_.snoozed.is_empty(),
                        };
                        if auto {
                            content = content.child(spacer().w_full());
                        }
                        let tone = if shelf == Shelf::Settled && target_section == Some(Section::Settled) {
                            Tone::Accent
                        } else if shelf == Shelf::Settled && dragging {
                            Tone::Emphasized
                        } else {
                            Tone::Muted
                        };
                        let e = el().key(key.clone()).w_full().offset(0.0, marker_shift).child(chrome::shelf_header(t, shelf, count, ui.expanded.contains(&shelf), tone).grow(1.0));
                        let e = if first { e } else { e.mt(1.0) };
                        first = false;
                        e
                    }
                }
            }
        };
        content = content.child(child);
    }
    let hidden = super::older_settled::hidden_count(model, ui);
    let history = &model.history;
    if ui.expanded.contains(&Shelf::Settled) && (hidden > 0 || history.loading || history.failed) && drag.is_none() {
        let label = if history.loading {
            "Loading".to_owned()
        } else if history.failed {
            "Could not load older threads. Retry".to_owned()
        } else {
            format!("Show {} more", hidden.min(s5_net::older_settled::PAGE_SIZE))
        };
        content = content.child(
            row()
                .key("sb-settled-more")
                .role("button")
                .label(label.clone())
                .w_full()
                .h(28.0)
                .mt(1.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(radius::MD)
                .hover(t.sb.sidebar_row_hover)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .focus_ring(2.0, -2.0, t.sb.ring)
                .child(icon(&i::CHEVRON_DOWN, 12.0).color(t.sb.muted_foreground))
                .child(text(label).font(theme::TEXT_XS).color(t.sb.muted_foreground))
                .disabled(history.loading)
                .on_press(super::older_settled::show_more)
                .on_key(|s: &mut App, e: &rune::KeyEvent, tx: &mut Tx| {
                    let plain = !(e.mods.shift || e.mods.ctrl || e.mods.alt || e.mods.logo || e.mods.cmd);
                    if plain && e.key == rune::Key::Left {
                        super::focus_row(s, super::Shelf::Settled.key(), tx);
                        return true;
                    }
                    false
                }),
        );
    }
    // rune has no focus setter: a `focus_return` marker unmounting while focus is in this list
    // hands focus to its target. It shows for one layout, which clears the request.
    if let Some(target) = &ui.focus_to {
        content = content.child(el().key("sb-focus-move").absolute(0.0, 0.0).size(0.0, 0.0).focus_return(target.clone()).on_layout(|s: &mut App, _| s.ui.shell.sidebar.focus_to = None));
    }
    // A column, so the list keeps its content height: a row would stretch it to the viewport,
    // leaving nothing to scroll.
    col().key("sb-scroll").w_full().grow(1.0).shrink().min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_with_unsent_text_is_marked_except_while_open() {
        let mut s = App::new();
        s.route = crate::Route::Settings("general".into());
        let id = Model::build(&s).threads[0].id.clone();
        let marked = |s: &App| {
            let model = Model::build(s);
            unsent_draft(s, &model, model.thread(&id).unwrap())
        };
        s.ui.chat.composer.drafts.entry(id.clone()).or_default();
        assert!(!marked(&s), "FAILED: an empty draft is no unsent draft");
        s.ui.chat.composer.drafts.get_mut(&id).unwrap().edit = rune::TextEdit::new("half a thought");
        assert!(marked(&s));
        s.route = crate::Route::Thread(id.clone());
        assert!(!marked(&s), "FAILED: the open thread's composer shows it already");
        s.route = crate::Route::Settings("general".into());
        super::super::drafts::discard(&mut s, &id);
        assert!(!marked(&s), "FAILED: discarding clears the marker");
    }

    #[test]
    fn a_two_line_rows_meta_line_shows_only_with_something_to_say() {
        let s = App::new();
        let th = |v: serde_json::Value| Thread::from_shell(&v);
        let plain = th(serde_json::json!({"id": "no-such-thread", "projectId": "p", "title": "t"}));
        assert_eq!(Meta::of(&s, &plain), None, "FAILED: without a branch, PR or terminal the icons move to the title line");
        let branched = th(serde_json::json!({"id": "no-such-thread", "projectId": "p", "title": "t", "branch": "feature"}));
        assert_eq!(Meta::of(&s, &branched), Some(Meta { machine: None, terminals: false }));
        // One environment: a scratch thread names no machine.
        let project = crate::data::s(&s.state().projects[0], "id").to_string();
        let scratch = th(serde_json::json!({"id": "no-such-thread", "projectId": project, "title": "t"}));
        assert_eq!(Meta::of(&s, &scratch), None);
    }

    #[test]
    fn crossing_between_pinned_and_active_waits_for_the_label() {
        let at = |section| Some(logic::DropTarget { section, pinned_order: Vec::new(), active_order: Vec::new() });
        let label = Some((100.0, 124.0));
        // Closest-centre flicker on the wrong side of the label keeps the section.
        assert_eq!(sticky(at(Section::Active), at(Section::Pinned), Some(95.0), label), at(Section::Pinned));
        assert_eq!(sticky(at(Section::Pinned), at(Section::Active), Some(130.0), label), at(Section::Active));
        // Past the far edge it switches.
        assert_eq!(sticky(at(Section::Active), at(Section::Pinned), Some(126.0), label), at(Section::Active));
        assert_eq!(sticky(at(Section::Pinned), at(Section::Active), Some(98.0), label), at(Section::Pinned));
        // Other sections are not sticky.
        assert_eq!(sticky(at(Section::Settled), at(Section::Pinned), Some(110.0), label), at(Section::Settled));
    }
}
