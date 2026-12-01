//! The model picker (ModelPickerPopover): a provider rail, the selected provider's models with
//! jump-shortcut hints, the effort column, and the permissions footer. It opens above the model chip.

use rune::{Align, Cursor, Cx, El, Key, KeyEvent, Side, TextEdit, Tx, col, el, icon, row, spacer, text, text_input};
use serde_json::{Value, json};

use super::provider_icons::{OPENAI, STAR_FILLED};
use super::search::{self, Searchable};
use super::{ModeOption, act, act_tx, draft_mut, provider, provider_icon, providers, selection, set_runtime_mode};
use crate::data;
use crate::icons;
use crate::theme::{self, AlphaMul, T, radius};
use crate::App;

const FAVORITES: &str = "favorites";

pub struct Ui {
    pub open: bool,
    /// The rail entry shown: a provider instance id or `favorites`.
    pub rail: Option<String>,
    pub query: TextEdit,
    /// The keyboard-highlighted row; none until the user moves through the list.
    pub active: Option<usize>,
    /// The row under the pointer, which shows its favorite star.
    pub hovered: Option<usize>,
    pub runtime_open: bool,
}

impl Default for Ui {
    fn default() -> Ui {
        Ui { open: false, rail: None, query: TextEdit::new(""), active: None, hovered: None, runtime_open: false }
    }
}

/// One model row (ModelListRow).
pub(super) struct Row {
    pub instance: String,
    pub slug: String,
    pub name: String,
    pub sub_provider: String,
    pub new: bool,
    /// The selected model the provider no longer lists.
    pub unavailable: bool,
}

fn row_of(instance: &str, m: &Value) -> Row {
    Row {
        instance: instance.to_owned(),
        slug: data::s(m, "slug").to_owned(),
        name: data::s(m, "name").to_owned(),
        sub_provider: data::s(m, "subProvider").to_owned(),
        new: data::s(m, "badge") == "new",
        unavailable: false,
    }
}

pub fn toggle(s: &mut App) {
    let p = &mut s.ui.chat.composer.picker;
    p.open = !p.open;
    p.rail = None;
    p.active = None;
    p.hovered = None;
    p.runtime_open = false;
    p.query = TextEdit::new("");
    p.query.focused = p.open;
}

/// `composer.mode` without the permissions chip: the picker opens on its permissions menu.
pub fn open_permissions(s: &mut App) {
    if !s.ui.chat.composer.picker.open {
        toggle(s);
    }
    s.ui.chat.composer.picker.runtime_open = true;
}

fn close(s: &mut App) {
    s.ui.chat.composer.picker.open = false;
    s.ui.chat.composer.picker.runtime_open = false;
    let key = super::draft_key(s, &super::route(s));
    if let Some(d) = s.ui.chat.composer.drafts.get_mut(&key) {
        d.edit.focused = true;
    }
}

/// Providers the rail lists: enabled ones, in config order.
fn rail_providers(s: &App) -> Vec<&Value> {
    providers(s).iter().filter(|p| p["enabled"] == true && data::s(p, "status") != "disabled").collect()
}

/// `applyInstanceModelPreferences`: a provider's models without its hidden ones (custom models
/// always show), in its saved `modelOrder`, then catalog order.
pub(super) fn listed<'a>(s: &App, p: &'a Value) -> Vec<&'a Value> {
    let prefs = &crate::settings::server_settings(s)["providerModelPreferences"][data::s(p, "instanceId")];
    ordered(p["models"].as_array().map(Vec::as_slice).unwrap_or_default(), prefs)
}

fn ordered<'a>(models: &'a [Value], prefs: &Value) -> Vec<&'a Value> {
    let mut out: Vec<&Value> = models.iter().filter(|m| m["isCustom"] == true || !hidden(prefs, data::s(m, "slug"))).collect();
    out.sort_by_key(|m| rank(&prefs["modelOrder"], data::s(m, "slug")).unwrap_or(usize::MAX));
    out
}

fn rank(list: &Value, slug: &str) -> Option<usize> {
    list.as_array()?.iter().position(|x| x.as_str() == Some(slug))
}

fn hidden(prefs: &Value, slug: &str) -> bool {
    rank(&prefs["hiddenModels"], slug).is_some()
}

/// The saved favorites (`{provider, model}`): the environment's, else the client's older copy.
pub(super) fn favorites(s: &App) -> Vec<(String, String)> {
    let server = &crate::settings::server_settings(s)["favorites"];
    let list = server.as_array().or_else(|| s.client_settings.values.get("favorites").and_then(Value::as_array));
    list.into_iter().flatten().filter_map(|f| Some((f["provider"].as_str()?.to_owned(), f["model"].as_str()?.to_owned()))).collect()
}

fn is_favorite(favorites: &[(String, String)], instance: &str, slug: &str) -> bool {
    favorites.iter().any(|(i, m)| i == instance && m == slug)
}

/// useToggleEnvironmentModelFavorite: sends the wanted state, so two clients cannot cancel out.
fn toggle_favorite(s: &mut App, instance: &str, slug: &str) {
    let favorite = !is_favorite(&favorites(s), instance, slug);
    let patch = json!({"setModelFavorites": [{"provider": instance, "model": slug, "favorite": favorite}]});
    crate::settings::request(s, "server.updateSettings", json!({ "patch": patch }));
}

/// Whether `instance` may be picked while the thread is bound to `locked`'s driver.
fn allowed(s: &App, locked: Option<&str>, instance: &str) -> bool {
    locked.is_none_or(|d| provider(s, instance).is_some_and(|p| data::s(p, "driver") == d))
}

fn rail(s: &App) -> String {
    s.ui.chat.composer.picker.rail.clone().or_else(|| selection(s).map(|(i, _)| i)).unwrap_or_else(|| FAVORITES.into())
}

fn is_searching(s: &App) -> bool {
    !s.ui.chat.composer.picker.query.text.trim().is_empty()
}

/// The rail entry's models, or while searching every ready provider's matches, best first; a
/// thread bound to one driver lists only that driver's models.
fn rows(s: &App) -> Vec<Row> {
    let mut list = if is_searching(s) { search_rows(s, &s.ui.chat.composer.picker.query.text) } else { rail_rows(s, &rail(s)) };
    let locked = super::locked_driver(s);
    list.retain(|r| allowed(s, locked.as_deref(), &r.instance));
    list
}

fn rail_rows(s: &App, r: &str) -> Vec<Row> {
    if r == FAVORITES {
        let favorites = favorites(s);
        let mut out = Vec::new();
        for p in rail_providers(s) {
            let instance = data::s(p, "instanceId");
            for m in listed(s, p) {
                if is_favorite(&favorites, instance, data::s(m, "slug")) {
                    out.push(row_of(instance, m));
                }
            }
        }
        return out;
    }
    let Some(p) = provider(s, r) else { return Vec::new() };
    let mut out: Vec<Row> = listed(s, p).into_iter().map(|m| row_of(r, m)).collect();
    // appendUnavailableDynamicModelSelection: a dynamic catalog keeps the thread's model listed
    // once it leaves the catalog, unless the user hid it.
    if let Some((instance, slug)) = selection(s)
        && instance == r
        && matches!(data::s(p, "driver"), "opencode" | "antigravity")
        && !p["models"].as_array().into_iter().flatten().any(|m| data::s(m, "slug") == slug)
        && !hidden(&crate::settings::server_settings(s)["providerModelPreferences"][r], &slug)
    {
        out.push(Row { instance, name: slug.clone(), slug, sub_provider: String::new(), new: false, unavailable: true });
    }
    out
}

fn search_rows(s: &App, query: &str) -> Vec<Row> {
    let favorites = favorites(s);
    let models: Vec<(&Value, &Value)> = rail_providers(s)
        .into_iter()
        .filter(|p| data::s(p, "status") == "ready")
        .flat_map(|p| listed(s, p).into_iter().map(move |m| (p, m)))
        .collect();
    let searchable: Vec<Searchable> = models
        .iter()
        .map(|(p, m)| Searchable {
            name: data::s(m, "name"),
            short_name: data::s(m, "shortName"),
            sub_provider: data::s(m, "subProvider"),
            driver: data::s(p, "driver"),
            provider_name: data::s(p, "displayName"),
            favorite: is_favorite(&favorites, data::s(p, "instanceId"), data::s(m, "slug")),
        })
        .collect();
    search::rank(&searchable, query)
        .into_iter()
        .map(|i| {
            let (p, m) = models[i];
            row_of(data::s(p, "instanceId"), m)
        })
        .collect()
}

fn pick(s: &mut App, instance: String, slug: String) {
    if !allowed(s, super::locked_driver(s).as_deref(), &instance) {
        return;
    }
    let d = draft_mut(s);
    if d.model.as_ref() != Some(&(instance.clone(), slug.clone())) {
        d.effort = None;
        d.options.clear();
    }
    d.model = Some((instance, slug));
    super::fanout::clear(s);
    super::apply_thread_pick(s);
    close(s);
}

/// Shift adds the model to the draft's models instead of replacing it (`additive`).
fn choose(s: &mut App, instance: String, slug: String, additive: bool) {
    if additive && super::fanout::enabled(s) {
        super::fanout::toggle(s, &instance, &slug);
    } else {
        pick(s, instance, slug);
    }
}

/// `modelPicker.nextProvider` / `previousProvider` (adjacentModelPickerProvider): step the rail
/// over favourites then each ready provider, wrapping, and clear the search.
pub fn step_provider(s: &mut App, e: &KeyEvent) -> bool {
    if !s.ui.chat.composer.picker.open {
        return false;
    }
    let direction: isize = if crate::panel::shortcut(s, e, "modelPicker.nextProvider") {
        1
    } else if crate::panel::shortcut(s, e, "modelPicker.previousProvider") {
        -1
    } else {
        return false;
    };
    let mut entries = vec![FAVORITES.to_string()];
    entries.extend(rail_providers(s).into_iter().filter(|p| data::s(p, "status") == "ready").map(|p| data::s(p, "instanceId").to_string()));
    let len = entries.len() as isize;
    let next = match entries.iter().position(|r| *r == rail(s)) {
        Some(i) => (i as isize + direction).rem_euclid(len),
        None if direction == 1 => 0,
        None => len - 1,
    };
    let p = &mut s.ui.chat.composer.picker;
    p.rail = Some(entries[next as usize].clone());
    p.active = None;
    p.query = TextEdit::new("");
    p.query.focused = true;
    true
}

fn on_key(s: &mut App, e: &KeyEvent, _tx: &mut Tx) -> bool {
    if step_provider(s, e) {
        return true;
    }
    let list = rows(s);
    // The rows' labels come from the same commands, so a rebound jump picks what it shows.
    if let Some(n) = (1..=9).find(|n| crate::panel::shortcut(s, e, &format!("modelPicker.jump.{n}"))) {
        if let Some(r) = list.into_iter().nth(n - 1) {
            pick(s, r.instance, r.slug);
        }
        return true;
    }
    let p = &mut s.ui.chat.composer.picker;
    match &e.key {
        Key::Down if !list.is_empty() => p.active = Some(p.active.map_or(0, |a| (a + 1) % list.len())),
        Key::Up if !list.is_empty() => p.active = Some(p.active.map_or(list.len() - 1, |a| (a + list.len() - 1) % list.len())),
        Key::Enter => {
            if let Some(r) = list.into_iter().nth(p.active.unwrap_or(0)) {
                choose(s, r.instance, r.slug, e.mods.shift);
            }
        }
        _ => return false,
    }
    true
}

/// A column row (ComposerModelEffort's ColumnRow): a label, Default, and a check when picked.
fn column_row(t: &T, key: String, label: &str, selected: bool, is_default: bool, description: &str) -> El {
    let mut r = row()
        .key(key)
        .h(32.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(theme::layout::CONTROL_RADIUS)
        .hover(t.c.accent)
        .cursor(Cursor::Pointer)
        .role("menuitemradio")
        .child(text(label.to_owned()).font(theme::TEXT_SM).color(t.c.foreground).truncate().shrink());
    if is_default && !selected {
        r = r.child(text("Default").font(theme::TEXT_XS).color(t.c.muted_foreground.alpha_mul(0.7)));
    }
    r = r.child(spacer());
    if selected {
        r = r.fill(t.c.accent).child(icon(&icons::CHECK, 14.0).color(t.c.foreground));
    }
    if !description.is_empty() {
        r = r.help(description.to_owned());
    }
    r
}

pub fn view(s: &App, _cx: &mut Cx<App>, t: &T) -> Vec<El> {
    let p = &s.ui.chat.composer.picker;
    if !p.open {
        return Vec::new();
    }
    let current = selection(s);
    let gathered = super::fanout::picks(s);
    let r = rail(s);
    let line = t.c.border.alpha_mul(0.7);
    let panel = t.c.muted.alpha_mul(0.4);
    let locked = super::locked_driver(s);

    // Rail: favourites, a divider, then each provider; a primary bar marks the shown entry.
    let rail_item = |key: String, mark: El, active: bool, ready: bool| {
        let id = key.clone();
        let mut item = el().key(format!("picker-rail-{key}")).w(44.0).h(40.0).center().child(mark);
        // An instance that isn't ready can't be browsed (opacity-50, disabled).
        item = if ready {
            item.cursor(Cursor::Pointer).hover(t.c.accent).on_press(move |s: &mut App| {
                let p = &mut s.ui.chat.composer.picker;
                p.rail = Some(id.clone());
                p.active = None;
            })
        } else {
            item.opacity(0.5)
        };
        if active {
            item = item.child(el().absolute(37.0, 10.0).size(3.0, 20.0).radius(radius::FULL).fill(t.c.primary));
        }
        item
    };
    let mut rail_col = col().w(44.0).h_full().pt(2.0).fill(t.c.muted.alpha_mul(0.3));
    rail_col = rail_col.child(rail_item(FAVORITES.into(), icon(&STAR_FILLED, 20.0).color(t.c.foreground), r == FAVORITES, true).help("Favorites"));
    rail_col = rail_col.child(el().h(5.0).w_full().center().child(el().h(1.0).w(20.0).fill(line)));
    let mut entries = rail_providers(s);
    // A thread bound to one driver lists that driver first and the rest disabled.
    if let Some(d) = &locked {
        entries.sort_by_key(|p| data::s(p, "driver") != d.as_str());
    }
    for prov in entries {
        let id = data::s(prov, "instanceId").to_string();
        let mark = provider_icon(t, data::s(prov, "driver"), 20.0);
        let name = data::s(prov, "displayName").to_string();
        let lockout = !allowed(s, locked.as_deref(), &id);
        let ready = data::s(prov, "status") == "ready" && !lockout;
        let help = if lockout { format!("{name} is unavailable in this thread. Start a new thread to switch providers.") } else { name };
        rail_col = rail_col.child(rail_item(id.clone(), mark, r == id, ready).help(help));
    }

    // Models: search, then one row per model.
    let search = row()
        .h(26.0)
        .w(239.0)
        .center_y()
        .child(icon(&icons::SEARCH, 16.0).color(t.c.muted_foreground.alpha_mul(0.55)).absolute(0.0, 5.0))
        .child(
            text_input(&p.query, theme::TEXT_SM.lh(26.0))
                .key("picker-search")
                .single_line()
                .w_full()
                .pl(20.0)
                .pr(9.0)
                .color(t.c.foreground)
                .placeholder("Search models...", t.c.placeholder)
                .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
                .on_edit(|s: &mut App| &mut s.ui.chat.composer.picker.query)
                .on_input_change(|s: &mut App, _| s.ui.chat.composer.picker.active = None)
                .on_input_key(super::act_key(s, on_key)),
        );
    let mut header = col().w_full().px(13.0).pt(9.0).pb(8.0).child(search);
    if p.query.focused {
        header = header.child(el().absolute(13.0, 41.0).w(290.0).h(1.0).fill(t.c.primary));
    }
    let list = rows(s);
    let searching = is_searching(s);
    let favorite_list = favorites(s);
    let in_favorites = r == FAVORITES && !searching;
    let mut models = col().w_full().px(8.0).pt(8.0);
    if list.is_empty() {
        let message = if searching {
            "No models found".to_string()
        } else if r == FAVORITES {
            "No favorites yet".to_string()
        } else {
            provider(s, &r).map(|p| data::s(p, "message").to_string()).filter(|m| !m.is_empty()).unwrap_or_else(|| "No models found".into())
        };
        models = models.child(text(message).font(theme::TEXT_SM).color(t.c.muted_foreground).wrap().px(5.0).py(6.0));
    }
    for (n, m) in list.into_iter().enumerate() {
        let driver = provider(s, &m.instance).map(|p| data::s(p, "driver").to_string()).unwrap_or_default();
        let provider_name = provider(s, &m.instance).map(|p| data::s(p, "displayName").to_string()).unwrap_or_default();
        let selected = match gathered {
            Some(models) => models.iter().any(|(i, slug)| *i == m.instance && *slug == m.slug),
            None => current.as_ref().is_some_and(|(i, slug)| *i == m.instance && *slug == m.slug),
        };
        let favorite = is_favorite(&favorite_list, &m.instance, &m.slug);
        let lit = p.active == Some(n) || p.hovered == Some(n);
        let mut label = row()
            .gap(8.0)
            .center_y()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .label(format!("{}, {provider_name}", m.name))
            .child(text(m.name.clone()).font(theme::TEXT_SM.lh(19.25)).color(t.c.foreground).truncate().shrink());
        if selected {
            label = label.child(icon(&icons::CHECK, 14.0).color(t.c.muted_foreground));
        }
        if !m.sub_provider.is_empty() {
            label = label.child(text(m.sub_provider.clone()).font(theme::TEXT_XS).color(t.c.muted_foreground.alpha_mul(0.7)).truncate().shrink());
        }
        if m.new {
            label = label.child(
                el().px(2.0)
                    .py(1.0)
                    .radius(radius::SM)
                    .fill(t.c.update.alpha_mul(0.15))
                    .border(1.0, t.c.update.alpha_mul(0.35))
                    .label("New model")
                    .child(text("NEW").font(theme::weight(theme::TEXT_3XS, theme::BOLD)).color(t.c.update_foreground)),
            );
        }
        if m.unavailable {
            label = label.child(
                el().h(18.0).px(6.0).center().radius(radius::SM).border(1.0, t.c.border).child(text("Unavailable").font(theme::TEXT_XS).color(t.c.foreground)),
            );
        }
        let mut r = row()
            .key(format!("picker-model-{}-{}", m.instance, m.slug))
            .h(34.0)
            .pl(13.0)
            .pr(12.0)
            .gap(8.0)
            .center_y()
            .radius(theme::layout::CONTROL_RADIUS)
            .cursor(Cursor::Pointer)
            .hover(t.c.accent)
            .on_hover_change(move |s: &mut App, inside, _| {
                let hovered = &mut s.ui.chat.composer.picker.hovered;
                if inside {
                    *hovered = Some(n);
                } else if *hovered == Some(n) {
                    *hovered = None;
                }
            })
            .child(provider_icon(t, &driver, 16.0))
            .child(label);
        // In Favorites every row is starred, so the star shows only on a lit row there.
        let star_shown = if favorite { lit || !in_favorites } else { lit };
        let star_label = if favorite { "Remove from favorites" } else { "Add to favorites" };
        let (fav_instance, fav_slug) = (m.instance.clone(), m.slug.clone());
        let star = if favorite { icon(&STAR_FILLED, 12.0).color(t.c.warning) } else { icon(&icons::STAR, 12.0).color(t.c.muted_foreground) };
        let mut star_button = el()
            .key(format!("picker-favorite-{}-{}", m.instance, m.slug))
            .size(24.0, 24.0)
            .center()
            .radius(radius::SM)
            .hover(t.c.accent)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(star_label)
            .help(star_label)
            .on_press(move |s: &mut App| toggle_favorite(s, &fav_instance, &fav_slug));
        if star_shown {
            star_button = star_button.child(star);
        }
        r = r.child(star_button);
        // The configured jump shortcut (modelJumpLabelsByKey): Ctrl+1 off macOS, none when unbound.
        let jump = if n < 9 { crate::shell::palette::shortcut_label(s, &format!("modelPicker.jump.{}", n + 1)) } else { String::new() };
        if !jump.is_empty() {
            r = r.child(
                el().h(20.0)
                    .px(4.0)
                    .center()
                    .radius(radius::SM)
                    .fill(t.c.foreground.alpha_mul(0.07))
                    .child(text(jump).font(theme::XS_MEDIUM).color(t.c.muted_foreground)),
            );
        }
        if p.active == Some(n) {
            r = r.fill(t.c.accent);
        }
        let (i2, m2) = (m.instance.clone(), m.slug.clone());
        models = models.child(r.on_press_tx(act_tx(s, move |s: &mut App, tx: &mut Tx| choose(s, i2.clone(), m2.clone(), tx.mods().shift))));
    }
    // A search spans every provider, so the rail steps aside (showSidebar).
    let middle = col()
        .w(if searching { 360.0 } else { 316.0 })
        .h_full()
        .fill(panel)
        .child(el().absolute(0.0, 0.0).w(1.0).h_full().fill(line))
        .child(header)
        .child(el().w_full().h(1.0).fill(line))
        .child(col().w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(models))
        // Inside the fixed height, so switching to or from a ChatGPT plan never resizes it.
        .children(gathered.is_none().then(|| chatgpt_sharing(s, t)).flatten());

    // Effort: the selected model's reasoning levels (or its reasoning switch, On and Off) under
    // the header that names them, then its other options (ComposerEffortColumn).
    let effort_label = current.as_ref().map(|(i, m)| super::model_name(s, i, m)).unwrap_or_default();
    let reasoning = super::reasoning_control(s);
    let switch = reasoning.clone().filter(|d| data::s(d, "type") == "boolean");
    let efforts = super::effort_options(s).map(|(_, o)| o).unwrap_or_default();
    let others = super::column_options(s);
    // Ultrathink in the prompt locks the levels and selects none of them.
    let locked = super::effort_locked(s);
    let chosen = if locked { None } else { super::effort(s) };
    let has_effort = !efforts.is_empty() || switch.is_some();
    let column_title = reasoning
        .as_ref()
        .filter(|_| has_effort)
        .map(|d| data::s(d, "label").to_owned())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| if !has_effort && !others.is_empty() { "Options".to_owned() } else { "Effort".to_owned() });
    let mut effort_body = col().w_full().px(9.0).mt(21.0);
    if !has_effort && others.is_empty() {
        effort_body = effort_body.child(row().h(32.0).px(8.0).center_y().child(text("No effort levels").font(theme::TEXT_SM).color(t.c.muted_foreground)));
    }
    if locked && !efforts.is_empty() {
        effort_body = effort_body.child(
            text(super::ULTRATHINK_IN_BODY_NOTE).font(theme::TEXT_XS).color(t.c.muted_foreground.alpha_mul(0.8)).wrap().w_full().px(8.0).pb(6.0).key("picker-effort-locked"),
        );
    }
    let effort_count = if switch.is_some() { 2 } else { efforts.len() };
    if let Some(d) = &switch {
        let on = super::option_value(s, d) == true;
        for value in [true, false] {
            let id = data::s(d, "id").to_owned();
            let label = if value { "On" } else { "Off" };
            let r = column_row(t, format!("picker-effort-{id}-{label}"), label, on == value, false, "");
            effort_body = effort_body.child(r.on_press(act(s, move |s: &mut App| super::set_option(s, &id, json!(value)))));
        }
    }
    for o in efforts {
        let id = data::s(&o, "id").to_owned();
        let selected = chosen.as_deref() == Some(id.as_str());
        let r = column_row(t, format!("picker-effort-{id}"), data::s(&o, "label"), selected, o["isDefault"] == true, data::s(&o, "description"));
        effort_body = effort_body.child(if locked {
            r.opacity(0.64).cursor(Cursor::NotAllowed)
        } else {
            r.on_press(act(s, move |s: &mut App| super::set_effort(s, id.clone())))
        });
    }
    if !others.is_empty() {
        let mut group = col().w_full().gap(2.0);
        if effort_count > 0 {
            group = group.mt(4.0).pt(4.0).child(el().absolute(0.0, 0.0).w_full().h(1.0).fill(line));
        }
        for d in &others {
            let id = data::s(d, "id").to_owned();
            let value = super::option_value(s, d);
            if data::s(d, "type") == "boolean" {
                let on = value == true;
                let next = !on;
                let option = id.clone();
                group = group.child(
                    row()
                        .key(format!("picker-option-{id}"))
                        .h(32.0)
                        .px(8.0)
                        .gap(6.0)
                        .center_y()
                        .radius(theme::layout::CONTROL_RADIUS)
                        .hover(t.c.accent)
                        .cursor(Cursor::Pointer)
                        .role("switch")
                        .child(text(data::s(d, "label").to_owned()).font(theme::TEXT_SM).color(t.c.foreground).truncate().shrink())
                        .child(spacer())
                        .child(text(if on { "On" } else { "Off" }).font(theme::TEXT_XS).color(t.c.muted_foreground))
                        .on_press(act(s, move |s: &mut App| super::set_option(s, &option, json!(next)))),
                );
                continue;
            }
            group = group.child(text(data::s(d, "label").to_owned()).font(theme::XS_MEDIUM).color(t.c.muted_foreground).px(8.0).pt(6.0).pb(4.0));
            for choice in d["options"].as_array().into_iter().flatten() {
                let choice_id = data::s(choice, "id").to_owned();
                let selected = value.as_str() == Some(choice_id.as_str());
                let option = id.clone();
                let r = column_row(t, format!("picker-option-{id}-{choice_id}"), data::s(choice, "label"), selected, choice["isDefault"] == true, data::s(choice, "description"));
                group = group.child(r.on_press(act(s, move |s: &mut App| super::set_option(s, &option, json!(choice_id)))));
            }
        }
        effort_body = effort_body.child(group);
    }
    let effort = col()
        .w(192.0)
        .h_full()
        .fill(panel)
        .child(el().absolute(0.0, 0.0).w(1.0).h_full().fill(line))
        .child(
            row()
                .w_full()
                .pl(13.0)
                .pr(12.0)
                .pt(12.0)
                .gap(8.0)
                .center_y()
                .child(text(column_title).font(theme::TEXT_SM).color(t.c.muted_foreground))
                .child(spacer())
                .child(text(effort_label).font(theme::TEXT_XS).color(t.c.muted_foreground).truncate().shrink()),
        )
        .child(col().w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(effort_body));

    // Footer: the speed toggle, then the permissions menu (ComposerPickerFooter).
    let options = super::runtime_mode_options(s);
    let mode = super::effective_runtime_mode(s);
    let mut footer = row().w_full().h(45.0).px(12.0).gap(8.0).center_y().fill(panel).child(el().absolute(0.0, 0.0).w_full().h(1.0).fill(line));
    if let Some(speed) = speed_control(s, t) {
        footer = footer.child(speed);
    }
    footer = footer.child(spacer());
    if let Some(current_mode) = options.iter().find(|o| o.mode == mode) {
        footer = footer.child(
            row()
                .key("picker-permissions")
                .h(28.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(radius::MD)
                .hover(t.c.accent)
                .cursor(Cursor::Pointer)
                .label(format!("Permissions: {}", current_mode.label))
                .child(icon(current_mode.icon, 14.0).color(t.c.muted_foreground))
                .child(text(current_mode.label).font(theme::TEXT_XS).color(t.c.muted_foreground))
                .child(icon(&icons::CHEVRON_UP, 12.0).color(t.c.muted_foreground))
                .on_press(|s: &mut App| {
                    let p = &mut s.ui.chat.composer.picker;
                    p.runtime_open = !p.runtime_open;
                }),
        );
    }

    let mut body = row().w_full().h(346.0);
    if !searching {
        body = body.child(rail_col);
    }
    let body = body.child(middle).child(effort);
    let card = col()
        .key("model-picker")
        .w(554.0)
        .radius(radius::LG)
        .fill(t.c.popover.alpha_mul(0.836))
        .backdrop_blur(16.0)
        .border(1.0, t.c.border)
        .shadow(8.0, 24.0, rune::Color::BLACK.alpha(if t.dark { 0.4 } else { 0.12 }))
        .clip_rounded(radius::LG)
        .padding(1.0)
        .child(body)
        .child(footer)
        .anchored(&super::keyed(s, "composer-model-chip"), Side::Top, Align::End, 4.0)
        .modal(true, act(s, close));
    let mut layers = vec![card];
    if p.runtime_open {
        layers.push(runtime_menu(s, t, &options, &mode, "picker-runtime-menu", "picker-permissions", Align::End));
    }
    layers
}

/// CHATGPT_USAGE_URL.
const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/#settings/Usage";

/// usesChatGptSharing: signed in to a ChatGPT plan shared through a workspace.
fn uses_chatgpt_sharing(provider: &Value) -> bool {
    data::s(&provider["auth"], "status") == "authenticated" && provider["auth"]["subscriptionSharing"] == true
}

/// ChatGptSharingControl: the selected provider bills a shared ChatGPT plan; ChatGptUsageButton.
fn chatgpt_sharing(s: &App, t: &T) -> Option<El> {
    let (instance, _) = selection(s)?;
    provider(s, &instance).filter(|p| uses_chatgpt_sharing(p))?;
    let muted = t.c.muted_foreground;
    let manage = crate::kit::Button::new("Manage usage")
        .variant("ghost-muted")
        .size("xs")
        .build(t)
        .child(icon(&icons::EXTERNAL_LINK, 14.0).color(muted))
        .on_press_tx(|_: &mut App, tx: &mut Tx| {
            let _ = tx.open_url(CHATGPT_USAGE_URL);
        });
    Some(
        row()
            .key("picker-chatgpt-sharing")
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(16.0)
            .center_y()
            .child(el().absolute(0.0, 0.0).w_full().h(1.0).fill(t.c.border))
            .child(row().gap(8.0).center_y().child(icon(&OPENAI, 14.0).color(muted)).child(text("Using ChatGPT plan").font(theme::TEXT_XS).color(muted)))
            .child(spacer())
            .child(manage),
    )
}

/// `composer-picker-chatgpt-sharing`: the picker on a Codex model billed to a shared ChatGPT plan.
pub(super) fn chatgpt_sharing_scene(s: &mut App) {
    super::on_replay_showcase(s);
    super::patch_config(s, |c| {
        for p in c["providers"].as_array_mut().into_iter().flatten().filter(|p| p["instanceId"] == "codex") {
            p["status"] = json!("ready");
            p["auth"] = json!({"status": "authenticated", "type": "chatgpt", "subscriptionSharing": true});
            p["models"] = json!([{"slug": "gpt-5.5", "name": "GPT-5.5"}, {"slug": "gpt-5.5-mini", "name": "GPT-5.5 Mini"}]);
        }
    });
    draft_mut(s).model = Some(("codex".into(), "gpt-5.5".into()));
    toggle(s);
    crate::shell::chatgpt_welcome::acknowledge_all(s);
}

/// SpeedControl: Codex service tiers, or Standard and Fast for a fast-mode switch.
fn speed_control(s: &App, t: &T) -> Option<El> {
    let d = super::speed_descriptor(s)?;
    let id = data::s(&d, "id").to_owned();
    let value = super::option_value(s, &d);
    let segments: Vec<(String, Value, bool)> = if data::s(&d, "type") == "boolean" {
        [(false, "Standard"), (true, "Fast")].into_iter().map(|(v, label)| (label.to_owned(), json!(v), (value == true) == v)).collect()
    } else {
        d["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| (data::s(o, "label").to_owned(), o["id"].clone(), value == o["id"]))
            .collect()
    };
    let mut group = row().key("picker-speed").padding(2.0).radius(radius::LG).fill(t.c.input.alpha_mul(0.4)).role("radiogroup").label(data::s(&d, "label").to_owned());
    for (label, v, checked) in segments {
        let option = id.clone();
        let fast = label == "Fast" || label == "Ultrafast";
        let mut segment = row()
            .key(format!("picker-speed-{label}"))
            .h(24.0)
            .px(8.0)
            .gap(4.0)
            .center_y()
            .radius(radius::MD)
            .cursor(Cursor::Pointer)
            .role("radio")
            .on_press(act(s, move |s: &mut App| super::set_option(s, &option, v.clone())));
        let ink = if checked { t.c.foreground } else { t.c.muted_foreground };
        if checked {
            segment = segment.fill(t.c.input.alpha_mul(0.72));
        }
        if fast {
            segment = segment.child(icon(&icons::ZAP, 12.0).color(ink));
        }
        group = group.child(segment.child(text(label).font(theme::TEXT_XS).color(ink)));
    }
    Some(group)
}

/// The permissions menu above `anchor`: the picker's footer toggle or the composer's chip. Modes
/// above an administrator's ceiling stay listed, disabled with the reason.
pub(super) fn runtime_menu(s: &App, t: &T, options: &[ModeOption], mode: &str, key: &str, anchor: &str, align: Align) -> El {
    menu_card(t, key).anchored(anchor, Side::Top, align, 4.0).children(runtime_rows(s, t, options, mode))
}

/// A composer popup menu's card.
pub(super) fn menu_card(t: &T, key: &str) -> El {
    col().key(key).w(300.0).padding(4.0).radius(radius::LG).fill(t.c.popover).border(1.0, t.c.border).shadow(8.0, 24.0, rune::Color::BLACK.alpha(0.3))
}

/// One row per runtime mode; a pick closes whichever menu holds them.
pub(super) fn runtime_rows(s: &App, t: &T, options: &[ModeOption], mode: &str) -> Vec<El> {
    let mut rows = Vec::new();
    for option in options {
        let id = option.mode;
        let description = option.disabled.clone().unwrap_or_else(|| option.description.to_owned());
        let mut item = row()
            .key(format!("runtime-{id}"))
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .radius(radius::MD)
            .child(icon(option.icon, 16.0).color(t.c.muted_foreground))
            .child(
                col().grow(1.0).shrink().min_w(0.0)
                    .child(text(option.label).font(theme::SM_MEDIUM).color(t.c.foreground))
                    .child(text(description).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap()),
            );
        item = if option.disabled.is_some() {
            item.opacity(0.4).cursor(Cursor::NotAllowed)
        } else {
            item.hover(t.c.accent).cursor(Cursor::Pointer).on_press(act(s, move |s: &mut App| {
                set_runtime_mode(s, id);
                s.ui.chat.composer.picker.runtime_open = false;
                s.ui.chat.composer.permissions_open = false;
                s.ui.chat.composer.more_open = false;
            }))
        };
        if id == mode {
            item = item.child(icon(&icons::CHECK, 14.0).color(t.c.foreground));
        }
        rows.push(item);
    }
    rows
}

#[cfg(test)]
mod tests {
    use rune::{Key, KeyEvent};
    use serde_json::json;

    use crate::{App, Route, data};

    fn chord(key: Key) -> KeyEvent {
        let mut e = KeyEvent::from(key);
        e.mods.cmd = true;
        e.mods.ctrl = !cfg!(target_os = "macos");
        e.mods.shift = true;
        e
    }

    #[test]
    fn model_preferences_hide_and_order_the_providers_models() {
        let models = [json!({"slug": "a"}), json!({"slug": "b"}), json!({"slug": "c"}), json!({"slug": "d", "isCustom": true})];
        let slugs = |prefs: serde_json::Value| super::ordered(&models, &prefs).into_iter().map(|m| data::s(m, "slug").to_owned()).collect::<Vec<_>>();
        assert_eq!(slugs(serde_json::Value::Null), ["a", "b", "c", "d"]);
        assert_eq!(
            slugs(json!({"hiddenModels": ["b", "d"], "modelOrder": ["c", "d"]})),
            ["c", "d", "a"],
            "FAILED: hidden models leave the picker (custom ones stay) and the saved order leads"
        );
    }

    #[test]
    fn the_provider_chords_step_the_rail_and_wrap() {
        let mut s = App::new();
        let id = s.state().threads.iter().find(|t| !data::s(t, "projectId").is_empty()).map(|t| data::s(t, "id").to_owned()).unwrap();
        if let data::Source::Fixture(state) = &mut s.src {
            let open = json!({"type": "identifier", "name": "modelPickerOpen"});
            state.config.get_or_insert_with(|| json!({}))["keybindings"] = json!([
                {"command": "modelPicker.previousProvider", "shortcut": {"key": "arrowup", "modKey": true, "shiftKey": true}, "whenAst": open},
                {"command": "modelPicker.nextProvider", "shortcut": {"key": "arrowdown", "modKey": true, "shiftKey": true}, "whenAst": open},
            ]);
        }
        s.navigate(Route::Thread(id));
        let ready: Vec<String> =
            super::rail_providers(&s).into_iter().filter(|p| data::s(p, "status") == "ready").map(|p| data::s(p, "instanceId").to_owned()).collect();
        assert!(!ready.is_empty(), "FAILED: the fixture has a ready provider");
        let (down, up) = (chord(Key::Down), chord(Key::Up));
        assert!(!super::step_provider(&mut s, &down), "FAILED: a closed picker lets the chord through");
        super::toggle(&mut s);
        s.ui.chat.composer.picker.rail = Some(super::FAVORITES.into());
        s.ui.chat.composer.picker.query.replace_text("opus");
        s.ui.chat.composer.picker.active = Some(2);
        assert!(crate::chat::composer::shortcut(&mut s, &down), "FAILED: the window chord reaches the picker");
        let p = &s.ui.chat.composer.picker;
        assert_eq!(p.rail.as_deref(), Some(ready[0].as_str()), "FAILED: next steps off favourites to the first provider");
        assert!(p.query.text.is_empty() && p.active.is_none(), "FAILED: stepping clears the search and the highlight");
        for _ in 1..ready.len() {
            assert!(super::step_provider(&mut s, &down));
        }
        assert!(super::step_provider(&mut s, &down));
        assert_eq!(super::rail(&s), super::FAVORITES, "FAILED: next wraps back to favourites");
        assert!(super::step_provider(&mut s, &up));
        assert_eq!(super::rail(&s), *ready.last().unwrap(), "FAILED: previous wraps to the last provider");
        assert!(super::on_key(&mut s, &up, &mut rune::Tx::default()), "FAILED: the focused search box takes the chord too");
        assert!(s.ui.chat.composer.picker.open, "FAILED: the picker stays open");
    }

    #[test]
    fn only_a_signed_in_shared_plan_shows_the_chatgpt_footer() {
        assert!(super::uses_chatgpt_sharing(&json!({"auth": {"status": "authenticated", "subscriptionSharing": true}})));
        assert!(!super::uses_chatgpt_sharing(&json!({"auth": {"status": "authenticated"}})));
        assert!(!super::uses_chatgpt_sharing(&json!({"auth": {"status": "unauthenticated", "subscriptionSharing": true}})));
    }
}
