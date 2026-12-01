//! `PreviewFindBar`: find on the shown page, over the page's top right. Typing starts a new
//! search, Enter and Shift+Enter or the arrows step through matches, and Escape or the close
//! button ends it and hands focus back to the page.

use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, row, text, text_input};

use super::{Cmd, TabId, action, send};
use crate::theme::{self, AlphaMul, T};
use crate::App;

/// Web's `maxLength` on the field.
const MAX_QUERY: usize = 200;

pub struct Find {
    pub tab: TabId,
    pub edit: TextEdit,
    /// `found-in-page`'s 1-based active match and match count, none until the page answers.
    pub result: Option<(u32, u32)>,
}

/// `canFindInPage`: a page this client's Chrome renders, not a server's tab, that loaded.
pub fn available(app: &App, tab: TabId) -> bool {
    let ui = &app.ui.panel.browser;
    let status = ui.browser.status(tab);
    ui.tabs.get(&tab).is_some_and(|t| t.stream.is_none() && t.remote.is_none()) && !super::idle(&status) && status.failure.is_none()
}

/// `handleFind`: opens the bar on the panel's tab, or refocuses and reselects an open one.
pub fn open(app: &mut App) {
    let tab = super::panel_tab(app);
    let Some(tab) = tab.filter(|&tab| available(app, tab)) else {
        crate::shell::palette::toast_info(app, "Find on page isn't available for this page", None);
        return;
    };
    let ui = &mut app.ui.panel.browser;
    if ui.find.as_ref().is_none_or(|f| f.tab != tab) {
        ui.find = Some(Find { tab, edit: TextEdit::new(""), result: None });
    }
    for t in ui.tabs.values_mut() {
        t.bar.focused = false;
    }
    if let Some(f) = ui.find.as_mut() {
        f.edit.focused = true;
        let end = f.edit.text.len();
        f.edit.set_selection(0, end);
    }
}

/// `closeFind`: drops the highlights and focuses the page, so the next Mod+F still reaches it.
pub fn close(app: &mut App, tx: &mut Tx) {
    if let Some(f) = app.ui.panel.browser.find.take() {
        send(app, Cmd::StopFind(f.tab));
        tx.focus("browser-page", false);
    }
}

/// Ends the bar without moving focus, when its tab is no longer the one shown.
pub fn dismiss(app: &mut App) {
    if let Some(f) = app.ui.panel.browser.find.take() {
        send(app, Cmd::StopFind(f.tab));
    }
}

fn query(f: &Find) -> String {
    f.edit.text.chars().take(MAX_QUERY).collect()
}

fn changed(app: &mut App) {
    let Some(f) = app.ui.panel.browser.find.as_mut() else { return };
    let (tab, text) = (f.tab, query(f));
    if text.is_empty() {
        f.result = None;
        send(app, Cmd::StopFind(tab));
    } else {
        send(app, Cmd::Find { tab, text, forward: true, new_session: true });
    }
}

fn step(app: &mut App, forward: bool) {
    let Some(f) = app.ui.panel.browser.find.as_ref() else { return };
    let (tab, text) = (f.tab, query(f));
    if !text.is_empty() {
        send(app, Cmd::Find { tab, text, forward, new_session: false });
    }
}

/// A `found-in-page` answer for the bar's tab.
pub fn found(app: &mut App, tab: TabId, active: u32, matches: u32) {
    if let Some(f) = app.ui.panel.browser.find.as_mut().filter(|f| f.tab == tab && !f.edit.text.is_empty()) {
        f.result = Some((active, matches));
    }
}

fn on_input_key(app: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    match e.key {
        Key::Enter => step(app, !e.mods.shift),
        Key::Escape => close(app, tx),
        _ => return false,
    }
    true
}

/// The counter: "active/matches" once the page answered, red when nothing matched.
fn label(f: &Find) -> (String, bool) {
    match f.result.filter(|_| !f.edit.text.is_empty()) {
        Some((active, matches)) => (format!("{}/{matches}", if matches == 0 { 0 } else { active }), matches == 0),
        None => (String::new(), false),
    }
}

/// The bar, `absolute top-3 right-3 w-[min(22rem,calc(100%-1.5rem))]` over the page.
pub fn bar(app: &App, t: &T, tab: TabId) -> Option<El> {
    let f = app.ui.panel.browser.find.as_ref().filter(|f| f.tab == tab && available(app, tab))?;
    let (count, none) = label(f);
    let navigable = f.result.is_some_and(|(_, n)| n > 0);
    let input = text_input(&f.edit, theme::TEXT_SM)
        .spellcheck(false)
        .key("browser-find-input")
        .single_line()
        .role("searchbox")
        .label("Find in page")
        .grow(1.)
        .min_w(0.)
        .color(t.c.foreground)
        .placeholder("Find in page", t.c.placeholder)
        .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
        .on_edit(|app: &mut App| &mut app.ui.panel.browser.find.as_mut().expect("the bar is open while it edits").edit)
        .on_input_key(on_input_key)
        .on_input_change(|app: &mut App, _| changed(app));
    Some(
        row()
            .key("browser-find")
            .role("search")
            .label("Find in page")
            .pin(None, Some(12.), Some(12.), None)
            .w(352_f32.min(app.ui.panel.browser.area.0 - 24.).max(160.))
            .h(36.)
            .pl(12.)
            .pr(6.)
            .gap(2.)
            .center_y()
            .radius(theme::radius::LG)
            .fill(t.c.popover)
            .border(1., if t.dark { Color::WHITE.alpha(0.1) } else { Color::BLACK.alpha(0.08) })
            .shadow(4., 16., Color::BLACK.alpha(if t.dark { 0.32 } else { 0.08 }))
            .child(input)
            .child(text(count).font(theme::TEXT_XS).color(if none { t.c.destructive } else { t.c.muted_foreground }).min_w(40.).px(2.).align(rune::Align::Center))
            .child(action("Previous match", &crate::icons::CHEVRON_UP).disabled(!navigable).on_press(|s: &mut App| step(s, false)).build(t))
            .child(action("Next match", &crate::icons::CHEVRON_DOWN).disabled(!navigable).on_press(|s: &mut App| step(s, true)).build(t))
            .child(action("Close find", &crate::icons::X).build(t).on_press_tx(|s: &mut App, tx: &mut Tx| close(s, tx))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_counter_reads_like_webs_and_turns_red_on_no_match() {
        let mut f = Find { tab: 1, edit: TextEdit::new("needle"), result: None };
        assert_eq!(label(&f), (String::new(), false), "FAILED: no answer yet, no counter");
        f.result = Some((2, 5));
        assert_eq!(label(&f), ("2/5".into(), false));
        f.result = Some((1, 0));
        assert_eq!(label(&f), ("0/0".into(), true), "FAILED: no matches read 0/0 in red");
        f.edit = TextEdit::new("");
        assert_eq!(label(&f), (String::new(), false), "FAILED: an empty query hides the counter");
    }

    fn shown(kind: &str) -> (App, TabId) {
        let mut app = App::new();
        let tab = super::super::scene(&mut app, kind);
        crate::panel::activate(&mut app, crate::panel::Surface::Browser(tab));
        (app, tab)
    }

    #[test]
    fn find_opens_on_a_page_this_client_renders_and_refocuses_an_open_bar() {
        let (mut app, tab) = shown("annotation");
        open(&mut app);
        let f = app.ui.panel.browser.find.as_mut().expect("FAILED: the bar opens on a local page");
        assert!(f.tab == tab && f.edit.focused);
        f.edit = TextEdit::new("sign");
        f.edit.focused = false;
        open(&mut app);
        let f = app.ui.panel.browser.find.as_ref().unwrap();
        assert!(f.edit.focused && f.edit.text == "sign", "FAILED: a second Mod+F keeps the query and refocuses it");
        found(&mut app, tab, 2, 4);
        assert_eq!(app.ui.panel.browser.find.as_ref().unwrap().result, Some((2, 4)));
        found(&mut app, tab + 1, 1, 1);
        assert_eq!(app.ui.panel.browser.find.as_ref().unwrap().result, Some((2, 4)), "FAILED: another tab's answer is ignored");
        dismiss(&mut app);
        assert!(app.ui.panel.browser.find.is_none());
    }

    #[test]
    fn a_server_tab_has_no_find_like_webs_can_find_in_page() {
        let (mut app, _) = shown("more");
        open(&mut app);
        assert!(app.ui.panel.browser.find.is_none(), "FAILED: a server-rendered tab can't find");
        assert_eq!(crate::shell::palette::toast_title(&app), Some("Find on page isn't available for this page"));
    }

    #[test]
    fn long_queries_stop_at_webs_max_length() {
        let f = Find { tab: 1, edit: TextEdit::new(&"x".repeat(300)), result: None };
        assert_eq!(query(&f).chars().count(), MAX_QUERY);
    }
}
