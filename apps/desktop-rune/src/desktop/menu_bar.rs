//! Electron's auto-hidden File, Edit, View, Window and Help menus off macOS.

use rune::{El, Key, KeyEvent, Modifier, TextEdit, Tx, col, el, row, text};

use crate::kit::{self, Menu, MenuEntry, MenuItem, Placement};
use crate::theme::{self, T};
use crate::{App, chat, panel};

pub(super) const HEIGHT: f32 = 27.;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Group {
    #[default]
    File,
    Edit,
    View,
    Window,
    Help,
}

impl Group {
    const ALL: [Self; 5] = [Self::File, Self::Edit, Self::View, Self::Window, Self::Help];

    fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Edit => "Edit",
            Self::View => "View",
            Self::Window => "Window",
            Self::Help => "Help",
        }
    }

    fn items(self) -> &'static [Option<Item>] {
        use Item::*;
        match self {
            Self::File => &[Some(Settings), None, Some(Quit)],
            Self::Edit => &[Some(Undo), Some(Redo), None, Some(Cut), Some(Copy), Some(Paste), Some(PasteText), Some(Delete), None, Some(SelectAll)],
            Self::View => &[Some(Reload), Some(ForceReload), Some(DeveloperTools), None, Some(ActualSize), Some(ZoomIn), Some(ZoomOut), None, Some(FullScreen)],
            Self::Window => &[Some(Minimize), Some(Maximize)],
            Self::Help => &[Some(Updates)],
        }
    }

    fn neighbor(self, delta: isize) -> Self {
        Self::ALL[(self as isize + delta).rem_euclid(Self::ALL.len() as isize) as usize]
    }
}

#[derive(Clone, Copy)]
enum Item {
    Settings, Quit, Undo, Redo, Cut, Copy, Paste, PasteText, Delete, SelectAll,
    Reload, ForceReload, DeveloperTools, ActualSize, ZoomIn, ZoomOut, FullScreen, Minimize, Maximize, Updates,
}

impl Item {
    fn display(self) -> (&'static str, &'static str) {
        match self {
            Self::Settings => ("Settings...", "Ctrl+,"),
            Self::Quit if cfg!(windows) => ("Exit", ""),
            Self::Quit => ("Quit", "Ctrl+Q"),
            Self::Undo => ("Undo", "Ctrl+Z"),
            Self::Redo if cfg!(windows) => ("Redo", "Ctrl+Y"),
            Self::Redo => ("Redo", "Ctrl+Shift+Z"),
            Self::Cut => ("Cut", "Ctrl+X"),
            Self::Copy => ("Copy", "Ctrl+C"),
            Self::Paste => ("Paste", "Ctrl+V"),
            Self::PasteText => ("Paste as Text", "Ctrl+Shift+V"),
            Self::Delete => ("Delete", ""),
            Self::SelectAll => ("Select All", "Ctrl+A"),
            Self::Reload => ("Reload", "Ctrl+R"),
            Self::ForceReload => ("Force Reload", "Ctrl+Shift+R"),
            Self::DeveloperTools => (super::DEVELOPER_TOOLS, "Ctrl+Shift+I"),
            Self::ActualSize => ("Actual Size", "Ctrl+0"),
            Self::ZoomIn => ("Zoom In", "Ctrl+="),
            Self::ZoomOut => ("Zoom Out", "Ctrl+-"),
            Self::FullScreen => ("Toggle Full Screen", "F11"),
            Self::Minimize => ("Minimize", "Ctrl+M"),
            Self::Maximize => ("Zoom", ""),
            Self::Updates => ("Check for Updates...", ""),
        }
    }

    fn enabled(self, s: &App) -> bool {
        let menu = &s.ui.desktop.menu_bar;
        let editor = menu.editor.and_then(|target| target.read(s)).filter(|edit| !edit.is_secure());
        match self {
            Self::Copy => menu.selection || editor.is_some_and(|edit| !edit.selected().is_empty()),
            Self::Cut => editor.is_some_and(|edit| !edit.selected().is_empty()),
            Self::Undo | Self::Redo | Self::Delete | Self::PasteText | Self::SelectAll => editor.is_some(),
            Self::Paste => menu.editable,
            _ => true,
        }
    }

    fn run(self, s: &mut App, tx: &mut Tx) {
        let menu = std::mem::take(&mut s.ui.desktop.menu_bar);
        match self {
            Self::Settings => super::open_settings(s),
            Self::Quit => crate::shell::quit::menu_quit(s, tx),
            Self::Reload => super::reload(s, false),
            Self::ForceReload => super::reload(s, true),
            Self::DeveloperTools => super::toggle_developer_tools(s, tx),
            Self::ActualSize => super::zoom(s, tx, None),
            Self::ZoomIn => super::zoom(s, tx, Some(super::ZOOM_STEP)),
            Self::ZoomOut => super::zoom(s, tx, Some(-super::ZOOM_STEP)),
            Self::FullScreen => tx.toggle_full_screen(),
            Self::Minimize => tx.minimize(),
            Self::Maximize => tx.toggle_maximized(),
            Self::Updates => super::check_for_updates(s),
            Self::Paste => tx.request_paste(),
            Self::Copy if menu.selection => {
                if let Some(selected) = tx.text_selection() {
                    tx.copy(selected.text().to_owned());
                }
            }
            Self::PasteText => {
                if let Some(target) = menu.editor {
                    tx.read_clipboard(move |s: &mut App, data, tx| {
                        if !data.text().is_empty() && target.read(s).is_some_and(|edit| edit.focused) {
                            target.apply(s, tx, |edit, _| edit.insert(data.text()));
                        }
                    });
                }
            }
            edit => {
                if let Some(target) = menu.editor {
                    target.apply(s, tx, |field, tx| match edit {
                        Self::Undo => field.undo(),
                        Self::Redo => field.redo(),
                        Self::Cut | Self::Copy => {
                            let selected = field.selected().to_owned();
                            if !selected.is_empty() {
                                if field.is_rich() {
                                    tx.copy_rich(rune::ClipboardContent::new(selected).with_html(field.selected_html()));
                                } else {
                                    tx.copy(selected);
                                }
                                if matches!(edit, Self::Cut) { field.insert(""); }
                            }
                        }
                        Self::Delete => { field.key(&KeyEvent::from(Key::Delete), None); }
                        Self::SelectAll => {
                            field.anchor = 0;
                            field.focus = field.text.len();
                        }
                        _ => {}
                    });
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Editor {
    Composer,
    File,
    FileSearch,
    Palette,
}

impl Editor {
    fn from_key(key: &str) -> Option<Self> {
        match key {
            "composer-editor" => Some(Self::Composer),
            "file-editor" => Some(Self::File),
            "files-search" => Some(Self::FileSearch),
            "palette-query" => Some(Self::Palette),
            _ => None,
        }
    }

    fn read(self, s: &App) -> Option<&TextEdit> {
        match self {
            Self::Composer => chat::composer::menu_editor(s),
            Self::File | Self::FileSearch => panel::menu_editor(s, matches!(self, Self::FileSearch)),
            Self::Palette => Some(&s.ui.shell.palette.query),
        }
    }

    fn apply(self, s: &mut App, tx: &mut Tx, edit: impl FnOnce(&mut TextEdit, &mut Tx)) {
        match self {
            Self::Composer => chat::composer::menu_edit(s, |field| edit(field, tx)),
            Self::File | Self::FileSearch => panel::menu_edit(s, matches!(self, Self::FileSearch), tx, edit),
            Self::Palette => {
                let old = s.ui.shell.palette.query.text.clone();
                edit(&mut s.ui.shell.palette.query, tx);
                if old != s.ui.shell.palette.query.text {
                    crate::shell::palette::search_changed(s, tx);
                }
            }
        }
    }
}

/// Electron's `context-menu` on editable text, for every field without a menu of its own
/// (`App::on_field_menu`): Rune hands it over where the platform has no native pop-up (Linux).
pub(crate) fn text_menu(s: &mut App, req: rune::FieldMenuRequest, _: &mut Tx) {
    let at = req.point();
    s.ui.desktop.text_menu = Some(((at.x, at.y), req.into_menu()));
}

/// A text menu row: its label, shortcut, Rune's item id (`None` disabled), and its check.
type TextRow = (String, &'static str, Option<String>, Option<bool>);

/// Rune's field menu as Electron shows it: a misspelled word's first five suggestions, then the
/// edits, each with its shortcut; separators are `None`. Submenus (the spellcheck languages) stay
/// with the native menus.
fn text_menu_rows(menu: &rune::PopupMenu) -> Vec<Option<TextRow>> {
    let mut rows = Vec::new();
    for entry in menu.entries() {
        match entry {
            rune::PopupEntry::Separator => {
                if rows.last().is_some_and(Option::is_some) {
                    rows.push(None);
                }
            }
            rune::PopupEntry::Item(item) => {
                let id = item.id();
                if id.strip_prefix("suggestion-").and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n >= 5) {
                    continue;
                }
                let shortcut = match id {
                    "cut" => Item::Cut.display().1,
                    "copy" => Item::Copy.display().1,
                    "paste" => Item::Paste.display().1,
                    "select-all" => Item::SelectAll.display().1,
                    _ => "",
                };
                let check = item.is_checked().then_some(true);
                rows.push(Some((item.title().to_owned(), shortcut, item.is_enabled().then(|| id.to_owned()), check)));
            }
            _ => {}
        }
    }
    if rows.last().is_some_and(Option::is_none) {
        rows.pop();
    }
    rows
}

pub(super) fn text_menu_view(s: &App, t: &T, overlays: &mut Vec<El>) {
    let Some(((x, y), popup)) = &s.ui.desktop.text_menu else { return };
    let mut menu = Menu::new("text-context-menu").native(true).width(198.).open(true).at(*x, *y)
        .on_close(|s: &mut App| s.ui.desktop.text_menu = None);
    for row in text_menu_rows(popup) {
        let Some((label, shortcut, id, check)) = row else {
            menu = menu.separator();
            continue;
        };
        let shortcut = if cfg!(target_os = "macos") { shortcut.replace("Ctrl+", "⌘") } else { shortcut.to_owned() };
        let mut item = MenuItem::new(label).preserve_editor_focus().disabled(id.is_none()).shortcut(shortcut);
        if let Some(check) = check {
            item = item.checked(check);
        }
        menu = menu.item(item.on_select_tx(move |s: &mut App, tx: &mut Tx| {
            s.ui.desktop.text_menu = None;
            tx.resolve_field_menu(id.as_deref());
        }));
    }
    menu.overlay(&kit::theme(t), overlays);
}

pub(super) fn text_menu_scene(s: &mut App) {
    crate::scene_clock(s);
    let item = |id: &str, title: &str| rune::PopupItem::new(id, title);
    let menu = rune::PopupMenu::new()
        .item(item("cut", "Cut").enabled(false))
        .item(item("copy", "Copy").enabled(false))
        .item(item("paste", "Paste"))
        .item(item("select-all", "Select All"));
    s.ui.desktop.text_menu = Some(((520., 440.), menu));
}

/// The composer with misspelled words, marked once the system checker has read them. Its
/// script variant right-clicks "teh" for the menu.
pub(super) fn spelling_scene(s: &mut App) {
    crate::scene_clock(s);
    chat::composer::set_text(s, "Plese fix the flaky login test and teh retry banner");
}

#[derive(Default)]
pub(super) struct Ui {
    pub(super) visible: bool,
    alt: Option<Modifier>,
    group: Group,
    open: bool,
    selected: Option<usize>,
    editable: bool,
    editor: Option<Editor>,
    selection: bool,
}

impl Ui {
    fn close(&mut self) {
        *self = Self::default();
    }

    fn toggle(&mut self, tx: &Tx) {
        if self.visible {
            self.close();
            return;
        }
        self.visible = true;
        self.editable = tx.focused_editable();
        self.editor = self.editable.then(|| tx.focused().and_then(Editor::from_key)).flatten();
        self.selection = tx.text_selection().is_some_and(|text| !text.text().is_empty());
    }

    fn open(&mut self, group: Group) {
        self.group = group;
        self.open = true;
        self.selected = None;
    }
}

pub(super) fn key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let ui = &mut s.ui.desktop.menu_bar;
    match event.key {
        Key::Modifier { modifier: key @ (Modifier::AltLeft | Modifier::AltRight), pressed } => {
            if pressed {
                ui.alt = if ui.alt.is_none() && !event.mods.ctrl && !event.mods.logo && !event.mods.shift { Some(key) } else { None };
            } else if ui.alt.take() == Some(key) {
                ui.toggle(tx);
                tx.instant();
                return true;
            }
            return false;
        }
        _ => ui.alt = None,
    }
    if cfg!(windows)
        && matches!(event.key, Key::Command('y' | 'Y'))
        && event.mods.ctrl && !event.mods.shift && !event.mods.alt && !event.mods.logo
        && tx.focused_editable()
        && let Some(target) = tx.focused().and_then(Editor::from_key)
        && target.read(s).is_some_and(|edit| !edit.is_secure())
    {
        s.ui.desktop.menu_bar.close();
        target.apply(s, tx, |edit, _| edit.redo());
        return true;
    }
    let ui = &mut s.ui.desktop.menu_bar;
    if !ui.visible {
        return false;
    }
    match event.key {
        Key::Escape => ui.close(),
        Key::Left | Key::Right => {
            ui.group = ui.group.neighbor(if event.key == Key::Left { -1 } else { 1 });
            ui.selected = None;
        }
        Key::Down | Key::Up => {
            ui.open = true;
            let group = ui.group;
            let selected = ui.selected;
            let rows: Vec<usize> = group.items().iter().enumerate()
                .filter_map(|(i, item)| item.filter(|item| item.enabled(s)).map(|_| i)).collect();
            if !rows.is_empty() {
                let up = event.key == Key::Up;
                let current = selected.and_then(|i| rows.iter().position(|&row| row == i));
                let next = current.map_or(if up { rows.len() - 1 } else { 0 }, |i| {
                    (i as isize + if up { -1 } else { 1 }).rem_euclid(rows.len() as isize) as usize
                });
                s.ui.desktop.menu_bar.selected = Some(rows[next]);
            }
        }
        Key::Enter => {
            if let Some(item) = ui.selected.and_then(|i| ui.group.items()[i]) {
                if item.enabled(s) { item.run(s, tx); }
            } else {
                ui.open = true;
            }
        }
        Key::Modifier { .. } => return false,
        _ => {
            ui.close();
            return false;
        }
    }
    true
}

pub(super) fn key_up(s: &mut App, event: &KeyEvent, _: &mut Tx) -> bool {
    let ui = &mut s.ui.desktop.menu_bar;
    if !matches!(event.key, Key::Modifier { .. }) {
        ui.alt = None;
    }
    if ui.visible && event.key == Key::Escape {
        ui.close();
        return true;
    }
    false
}

pub(super) fn focus(s: &mut App, focused: bool, _: &mut Tx) {
    if !focused {
        s.ui.desktop.menu_bar.close();
    }
}

pub(super) fn view(s: &App, t: &T, overlays: &mut Vec<El>) {
    let ui = &s.ui.desktop.menu_bar;
    let k = kit::theme(t);
    let outside = kit::motion::layer().key("app-menu-outside")
        .preserve_focus_on_press(true).keeps_text_selection()
        .on_press(|s: &mut App| s.ui.desktop.menu_bar.close());
    let mut popups = Vec::new();
    let mut bar = row().key("app-menu-bar").transition(rune::Transition::none()).role("menubar").label("Application menu")
        .w_full().h(HEIGHT - 1.).px(5.).gap(2.).center_y().fill(t.c.background)
        .preserve_focus_on_press(true).keeps_text_selection()
        .on_press(|s: &mut App| s.ui.desktop.menu_bar.close());
    for group in Group::ALL {
        let selected = ui.group == group;
        let active = selected && ui.open;
        let button = row().key(format!("app-menu-{}-button", group.label()))
            .h(22.).px(8.).center_y().radius(4.).transition(rune::Transition::none())
            .role("menuitem").label(group.label())
            .preserve_focus_on_press(true).keeps_text_selection()
            .fill(if selected { t.c.accent } else { rune::Color::TRANSPARENT })
            .hover(t.c.accent)
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                tx.instant();
                let ui = &mut s.ui.desktop.menu_bar;
                if ui.open && ui.group == group {
                    ui.open = false;
                    ui.selected = None;
                } else {
                    ui.open(group);
                }
            })
            .on_hover(move |s: &mut App| {
                let ui = &mut s.ui.desktop.menu_bar;
                if ui.open && ui.group != group { ui.open(group); }
            })
            .child(text(group.label()).font(theme::TEXT_XS).color(t.c.contrast_foreground));
        let entries = if active {
            group.items().iter().enumerate().map(|(i, item)| {
                let Some(item) = *item else { return MenuEntry::Separator };
                let (label, shortcut) = item.display();
                let row = MenuItem::new(label).preserve_editor_focus().disabled(!item.enabled(s))
                    .on_select_tx(move |s: &mut App, tx: &mut Tx| item.run(s, tx));
                let row = if ui.selected == Some(i) { row.state(kit::State::Hover) } else { row };
                MenuEntry::item(if shortcut.is_empty() { row } else { row.shortcut(shortcut) })
            }).collect()
        } else {
            Vec::new()
        };
        bar = bar.child(Menu::new(format!("app-menu-{}", group.label()))
            .trigger(button).entries(entries).open(active).placement(Placement::BottomStart)
            .min_width(if group == Group::View { 300. } else { 250. }).gutter(2.)
            .build(&k, &mut popups).self_center());
    }
    let bar = col().pin(Some(0.), Some(0.), Some(0.), None).h(HEIGHT).transition(rune::Transition::none())
        .instant_changes().child(bar).child(el().w_full().h(1.).fill(t.c.border));
    // One modal over the app, so the bar takes the pointer over a dialog too: Rune leaves input
    // only to the topmost modal, as Electron's native bar sits outside the page.
    overlays.push(kit::motion::layer().key("app-menu").modal(false, |s: &mut App| s.ui.desktop.menu_bar.close())
        .child(outside).child(bar).children(popups));
}

pub(super) fn scene(s: &mut App) {
    scene_bar(s);
    s.ui.desktop.menu_bar.open(Group::View);
}

pub(super) fn scene_bar(s: &mut App) {
    crate::scene_clock(s);
    s.ui.desktop.menu_bar.visible = true;
}

pub(super) fn scene_file(s: &mut App) {
    scene_bar(s);
    s.ui.desktop.menu_bar.open(Group::File);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_menu_offers_five_suggestions_above_the_edits_its_flags_allow() {
        let rows = |menu: &rune::PopupMenu| -> Vec<Option<(String, bool)>> {
            text_menu_rows(menu).into_iter().map(|row| row.map(|(label, _, id, _)| (label, id.is_some()))).collect()
        };
        let item = |id: &str, title: &str| rune::PopupItem::new(id, title);
        let edits = rune::PopupMenu::new().item(item("cut", "Cut").enabled(false)).item(item("paste", "Paste"));
        assert_eq!(rows(&edits), [Some(("Cut".to_owned(), false)), Some(("Paste".to_owned(), true))]);
        let words = ["the", "tea", "ten", "tee", "eh", "Te"];
        let spelled = rune::PopupMenu::new()
            .items(words.iter().enumerate().map(|(n, w)| item(&format!("suggestion-{n}"), w)))
            .separator()
            .item(item("paste", "Paste"));
        let labels: Vec<_> = rows(&spelled).into_iter().map(|row| row.map(|(label, _)| label)).collect();
        assert_eq!(labels, [Some("the"), Some("tea"), Some("ten"), Some("tee"), Some("eh"), None, Some("Paste")].map(|l| l.map(String::from)));
        assert_eq!(text_menu_rows(&spelled)[6].as_ref().map(|r| r.1), Some("Ctrl+V"));
    }

    #[test]
    fn alt_alone_toggles_and_other_keys_cancel_it() {
        let mut s = App::new();
        let mut tx = Tx::default();
        let alt = |pressed| KeyEvent::from(Key::Modifier { modifier: Modifier::AltLeft, pressed });
        key(&mut s, &alt(true), &mut tx);
        key_up(&mut s, &KeyEvent::from(Key::Text("x".into())), &mut tx);
        assert!(!key(&mut s, &alt(false), &mut tx));
        assert!(!s.ui.desktop.menu_bar.visible);
        for visible in [true, false, true] {
            key(&mut s, &alt(true), &mut tx);
            assert!(key(&mut s, &alt(false), &mut tx));
            assert_eq!(s.ui.desktop.menu_bar.visible, visible);
        }
        key(&mut s, &KeyEvent::from(Key::Escape), &mut tx);
        assert!(!s.ui.desktop.menu_bar.visible);
    }

    #[test]
    fn the_visible_bar_handles_pointer_dismissal_and_invokes_its_commands() {
        fn draw(s: &App, cx: &mut rune::Cx<App>) -> El {
            let theme = theme::theme(true);
            let content = el().key("menu-test-content").w_full().h_full().modal(false, |_: &mut App| {});
            super::super::frame(s, cx, content, &theme)
        }

        if cfg!(target_os = "macos") {
            return;
        }
        let mut runtime = rune::Runtime::new(App::new(), draw, (600., 400.), rune::Env::new(true, 1.));
        runtime.set_modifier_keys(true);
        runtime.on_key = Some(key);
        runtime.frame(0.0);
        let tap_alt = |rt: &mut rune::Runtime<App>| {
            for pressed in [true, false] {
                rt.key(KeyEvent::from(Key::Modifier { modifier: Modifier::AltLeft, pressed }));
                rt.frame(0.0);
            }
            assert!(rt.state.ui.desktop.menu_bar.visible);
        };
        let click = |rt: &mut rune::Runtime<App>, x, y| {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
        };

        tap_alt(&mut runtime);
        click(&mut runtime, 580., 150.);
        assert!(!runtime.state.ui.desktop.menu_bar.visible, "clicking outside must immediately hide the revealed bar");

        tap_alt(&mut runtime);
        let (x, y) = runtime.find("app-menu-File-button").expect("File menu button");
        click(&mut runtime, x, y);
        assert!(runtime.state.ui.desktop.menu_bar.open, "clicking the File button must open its menu immediately");
        runtime.frame(0.35);
        let (x, y) = runtime.find("app-menu-File-item0").expect("Settings command");
        click(&mut runtime, x, y);
        assert_eq!(runtime.state.route, crate::Route::Settings("general".into()));
        assert!(!runtime.state.ui.desktop.menu_bar.visible, "choosing Settings must hide the bar");
    }

    #[test]
    fn arrow_keys_skip_disabled_items_and_separators() {
        let mut s = App::new();
        let mut tx = Tx::default();
        s.ui.desktop.menu_bar.visible = true;
        s.ui.desktop.menu_bar.open(Group::View);
        for expected in [0, 1, 2, 4, 5] {
            key(&mut s, &KeyEvent::from(Key::Down), &mut tx);
            assert_eq!(s.ui.desktop.menu_bar.selected, Some(expected));
        }
        key(&mut s, &KeyEvent::from(Key::Right), &mut tx);
        assert!(s.ui.desktop.menu_bar.group == Group::Window);
        assert!(s.ui.desktop.menu_bar.selected.is_none());
        assert!(!Item::Cut.enabled(&s));
    }
}
