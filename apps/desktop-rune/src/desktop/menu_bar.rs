//! Electron's auto-hidden File, Edit, View, Window and Help menus off macOS.

use rune::spell::Misspelling;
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
            Self::FullScreen => super::toggle_fullscreen(),
            Self::Minimize => tx.minimize(),
            Self::Maximize => { let _ = super::with_window(|w| w.set_maximized(!w.is_maximized())); }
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

/// A right-click menu on an editable field: the field it acts on, where it opened, and the
/// misspelled word the right-click landed on and selected.
pub(super) struct TextMenu {
    editor: Editor,
    at: (f32, f32),
    misspelling: Option<Misspelling>,
}

const TEXT_MENU: [Item; 4] = [Item::Cut, Item::Copy, Item::Paste, Item::SelectAll];

/// Electron's `context-menu` on editable text: spelling suggestions for a misspelled word, then
/// Cut, Copy, Paste and Select All for the keyed field, which the right-click focuses as
/// Chromium's does.
pub(crate) fn text_menu(key: &'static str) -> impl Fn(&mut App, rune::PointerPress, &mut Tx) + 'static {
    move |s, at, tx| {
        let Some(editor) = Editor::from_key(key) else { return };
        tx.focus_first_in(key);
        s.ui.desktop.text_menu = Some(TextMenu { editor, at: (at.x, at.y), misspelling: tx.misspelling().cloned() });
    }
}

/// Electron's rows for a misspelled word: its first five suggestions, else a disabled
/// "No suggestions".
fn spelling_items(m: &Misspelling) -> Vec<(String, bool)> {
    if m.suggestions.is_empty() {
        return vec![("No suggestions".to_owned(), false)];
    }
    m.suggestions.iter().take(5).map(|s| (s.clone(), true)).collect()
}

/// `replaceMisspelling`: the word becomes `with` in one undo step, if the field still holds it.
fn replace_misspelling(field: &mut TextEdit, m: &Misspelling, with: &str) {
    if field.text.get(m.range.clone()) == Some(m.word.as_str()) {
        field.break_history_group();
        field.set_selection(m.range.start, m.range.end);
        field.insert(with);
        field.break_history_group();
    }
}

/// Electron's `editFlags`: Cut and Copy need a selection, and a secure field only takes Paste.
fn text_menu_items(field: Option<&TextEdit>) -> [(Item, bool); 4] {
    let secure = field.is_some_and(TextEdit::is_secure);
    let selected = !secure && field.is_some_and(|field| !field.selected().is_empty());
    TEXT_MENU.map(|item| (item, match item {
        Item::Cut | Item::Copy => selected,
        Item::SelectAll => !secure,
        _ => true,
    }))
}

pub(super) fn text_menu_view(s: &App, t: &T, overlays: &mut Vec<El>) {
    let Some(TextMenu { editor, at, misspelling }) = &s.ui.desktop.text_menu else { return };
    let (editor, at) = (*editor, *at);
    let mut menu = Menu::new("text-context-menu").native(true).width(198.).open(true).at(at.0, at.1)
        .on_close(|s: &mut App| s.ui.desktop.text_menu = None);
    if let Some(m) = misspelling {
        for (label, enabled) in spelling_items(m) {
            let (m, with) = (m.clone(), label.clone());
            menu = menu.item(MenuItem::new(label).preserve_editor_focus().disabled(!enabled)
                .on_select_tx(move |s: &mut App, tx: &mut Tx| {
                    s.ui.desktop.text_menu = None;
                    editor.apply(s, tx, |field, _| replace_misspelling(field, &m, &with));
                }));
        }
        menu = menu.separator();
    }
    for (item, enabled) in text_menu_items(editor.read(s)) {
        let (label, shortcut) = item.display();
        let shortcut = if cfg!(target_os = "macos") { shortcut.replace("Ctrl+", "⌘") } else { shortcut.to_owned() };
        menu = menu.item(MenuItem::new(label).preserve_editor_focus().disabled(!enabled).shortcut(shortcut)
            .on_select_tx(move |s: &mut App, tx: &mut Tx| {
                s.ui.desktop.text_menu = None;
                s.ui.desktop.menu_bar = Ui { editable: true, editor: Some(editor), ..Ui::default() };
                item.run(s, tx);
            }));
    }
    menu.overlay(&kit::theme(t), overlays);
}

pub(super) fn text_menu_scene(s: &mut App) {
    crate::scene_clock(s);
    s.ui.desktop.text_menu = Some(TextMenu { editor: Editor::Composer, at: (520., 440.), misspelling: None });
}

const SPELLING_SCENE: &str = "Plese fix the flaky login test and teh retry banner";

/// The composer with misspelled words, marked once the system checker has read them.
pub(super) fn spelling_scene(s: &mut App) {
    crate::scene_clock(s);
    chat::composer::set_text(s, SPELLING_SCENE);
}

/// A right-click on "teh": the word selected, its suggestions above Cut.
pub(super) fn spelling_menu_scene(s: &mut App) {
    spelling_scene(s);
    let start = SPELLING_SCENE.find("teh").unwrap_or(0);
    let range = start..start + 3;
    chat::composer::menu_edit(s, |field| field.set_selection(range.start, range.end));
    let misspelling = Misspelling { word: "teh".into(), suggestions: rune::spell::suggestions("teh"), range };
    s.ui.desktop.text_menu = Some(TextMenu { editor: Editor::Composer, at: (520., 440.), misspelling: Some(misspelling) });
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
    overlays.push(kit::motion::layer().key("app-menu-outside")
        .preserve_focus_on_press(true).keeps_text_selection()
        .on_press(|s: &mut App| s.ui.desktop.menu_bar.close()));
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
    overlays.push(col().pin(Some(0.), Some(0.), Some(0.), None).h(HEIGHT).transition(rune::Transition::none())
        .instant_changes().child(bar).child(el().w_full().h(1.).fill(t.c.border)));
    overlays.extend(popups);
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
    fn the_text_menu_follows_electrons_edit_flags() {
        let enabled = |field: Option<&TextEdit>| text_menu_items(field).map(|(item, on)| (item.display().0, on));
        let mut field = TextEdit::new("hello world");
        assert_eq!(enabled(Some(&field)), [("Cut", false), ("Copy", false), ("Paste", true), ("Select All", true)]);
        field.anchor = 0;
        field.focus = 5;
        assert_eq!(enabled(Some(&field)), [("Cut", true), ("Copy", true), ("Paste", true), ("Select All", true)]);
        let secret = TextEdit::new("hunter2").secure();
        assert_eq!(enabled(Some(&secret)), [("Cut", false), ("Copy", false), ("Paste", true), ("Select All", false)], "a password only takes Paste");
        assert_eq!(enabled(None), [("Cut", false), ("Copy", false), ("Paste", true), ("Select All", true)], "a field the right-click is still focusing");
    }

    #[test]
    fn a_misspelling_offers_five_suggestions_and_replaces_in_one_undo() {
        let word = |suggestions: &[&str]| Misspelling { word: "teh".into(), range: 4..7, suggestions: suggestions.iter().map(|s| s.to_string()).collect() };
        assert_eq!(spelling_items(&word(&[])), [("No suggestions".to_owned(), false)]);
        let many = word(&["the", "tea", "ten", "tee", "eh", "Te"]);
        assert_eq!(spelling_items(&many).iter().map(|(l, on)| (l.as_str(), *on)).collect::<Vec<_>>(), [("the", true), ("tea", true), ("ten", true), ("tee", true), ("eh", true)]);
        let mut field = TextEdit::new("fix teh test");
        field.set_selection(4, 7);
        replace_misspelling(&mut field, &many, "the");
        assert_eq!(field.text, "fix the test");
        field.undo();
        assert_eq!(field.text, "fix teh test", "one undo restores the word");
        let mut moved = TextEdit::new("fix it");
        replace_misspelling(&mut moved, &many, "the");
        assert_eq!(moved.text, "fix it", "a field that changed since the right-click is left alone");
    }

    /// The platform's own checker on the CI machine: Hunspell on Linux, ISpellChecker on Windows.
    #[test]
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    fn the_system_checker_flags_teh_and_suggests_the() {
        let text = "I saw teh cat yesterday";
        let flagged: Vec<&str> = rune::spell::misspelled(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(flagged, ["teh"]);
        let fixes = rune::spell::suggestions("teh");
        assert!(fixes.iter().any(|s| s == "the"), "{fixes:?}");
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
