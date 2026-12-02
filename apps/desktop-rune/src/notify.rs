//! Thread notifications (apps/web `ThreadNotificationCoordinator`): a thread finishing or asking
//! for input plays a sound, shows an in-app toast while the window is focused on another thread,
//! or a desktop notification while the window is in the background, and the dock badge counts
//! the desktop notifications not yet seen. Settings > General's "Notifications" and "In-app
//! notifications" drive it.

#[cfg(target_os = "linux")]
mod linux;
mod sound;

use std::collections::{HashMap, HashSet};

use rune::Tx;

use crate::shell::sidebar::logic::{self, Status, Thread};
use crate::{App, Route, icons};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Input,
    Completion,
}

/// `ThreadNotificationObservation`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Observation {
    /// Run and status while the thread needs attention.
    pub attention: Option<String>,
    /// Idle, and the latest run completed.
    pub settled: bool,
    pub completed_at: Option<i64>,
}

/// `createThreadNotificationGate`: decides which transitions notify, each completion once.
#[derive(Default)]
pub struct Gate {
    handled: HashMap<String, i64>,
}

impl Gate {
    fn skip(&mut self, key: &str, at: Option<i64>) {
        if let Some(at) = at
            && self.handled.get(key).is_none_or(|h| at > *h)
        {
            self.handled.insert(key.to_string(), at);
        }
    }

    pub fn observe(&mut self, key: &str, prior: Option<&Observation>, next: &Observation, archived: bool, quiet: bool) -> Option<Kind> {
        // The first sighting, archived threads, and stopped runs never notify completion.
        if prior.is_none() || archived || quiet {
            self.skip(key, next.completed_at);
        }
        let prior = prior.filter(|_| !archived)?;
        if next.attention.is_some() && next.attention != prior.attention {
            return Some(Kind::Input);
        }
        let at = next.completed_at.filter(|_| next.settled)?;
        if self.handled.get(key).is_some_and(|h| at <= *h) {
            return None;
        }
        self.handled.insert(key.to_string(), at);
        Some(Kind::Completion)
    }

    pub fn retain(&mut self, keys: &HashSet<String>) {
        self.handled.retain(|k, _| keys.contains(k));
    }
}

/// The observation a shell row gives, with the status the toast's title and icon follow.
/// `child` is a hidden subagent's or side chat's request on this row, as web's coordinator reads
/// `pendingSubagentRequestsAtom`.
pub fn observe_row(row: &serde_json::Value, child: Option<logic::ChildRequest>) -> (Thread, Status, Observation) {
    let thread = Thread::from_shell(row).with_child_request(child);
    let run_status = thread.run.as_ref().map(|r| r.status.as_str());
    let mut status = logic::status(&thread);
    if status == Status::Ready && run_status == Some("failed") {
        status = Status::Failed;
    }
    let attention = matches!(status, Status::Input | Status::Request | Status::Approval | Status::Failed | Status::Limited)
        .then(|| format!("{}:{status:?}", thread.run.as_ref().map(|r| r.id.as_str()).unwrap_or_default()));
    let settled = status == Status::Ready && run_status == Some("completed");
    let completed_at = thread.run.as_ref().and_then(|r| r.completed_at).filter(|_| settled);
    (thread, status, Observation { attention, settled, completed_at })
}

/// One environment's watch (`WatchedEnvironment`): each keeps its own gate, so an environment that
/// drops leaves the others notifying.
#[derive(Default)]
struct Watched {
    gate: Gate,
    previous: HashMap<String, Observation>,
    revision: Option<u64>,
    /// The hidden-child requests the last observation saw.
    flags: Vec<(String, logic::ChildRequest)>,
}

#[derive(Default)]
pub struct Ui {
    watched: HashMap<String, Watched>,
    /// The native window is in the background (`document.hasFocus()` is false).
    pub background: bool,
    /// Threads with a desktop notification the user has not come back for: the badge count.
    pending: Vec<String>,
    badge: usize,
    clicked: Option<String>,
    applied_mode: Option<String>,
    sounds: Option<[sound::Sound; 2]>,
    /// What the last `observe` read, while every environment was live.
    seen: Option<Seen>,
}

/// Everything `observe` reads: settings, each environment's rows by address and revision, and
/// what hides or flags a row. Unchanged, a pass finds nothing new, so it is skipped.
#[derive(PartialEq)]
struct Seen {
    mode: String,
    in_app: bool,
    sources: Vec<(String, usize, u64, usize, usize, bool)>,
    tags: HashMap<String, Vec<String>>,
    env_keys: HashMap<String, String>,
}

/// Fixture rows change in place without a revision, so only live environments are remembered.
fn seen(s: &App) -> Option<Seen> {
    let mut sources = vec![];
    for key in crate::env::keys(s) {
        let src = crate::env::source(s, &key)?;
        if !matches!(src, crate::data::Source::Live(_)) {
            return None;
        }
        let st = src.state();
        sources.push((key, std::ptr::from_ref(st) as usize, st.shell_revision, st.threads.as_ptr() as usize, st.archived.as_ptr() as usize, st.shell_ready));
    }
    Some(Seen {
        mode: mode(s).to_owned(),
        in_app: in_app(s),
        sources,
        tags: crate::shell::sidebar::hidden_tags(s),
        env_keys: crate::shell::sidebar::env_keys(s),
    })
}

fn mode(s: &App) -> &str {
    s.client_settings.values.get("notificationMode").and_then(|v| v.as_str()).unwrap_or("off")
}
fn in_app(s: &App) -> bool {
    s.client_settings.values.get("inAppNotificationsEnabled").and_then(|v| v.as_bool()).unwrap_or(false)
}
fn has_sound(mode: &str) -> bool {
    mode == "sound" || mode == "notifications-and-sound"
}
fn has_desktop(mode: &str) -> bool {
    mode == "notifications" || mode == "notifications-and-sound"
}

pub fn window_focus(s: &mut App, focused: bool) {
    s.ui.notify.background = !focused;
    // A modifier released in another app never reaches this window.
    crate::shell::sidebar::release_jump(s);
    if focused {
        clear_pending(s);
    }
}

fn clear_pending(s: &mut App) {
    os::withdraw(&s.ui.notify.pending);
    s.ui.notify.pending.clear();
    sync_badge(s);
}

fn sync_badge(s: &mut App) {
    let count = s.ui.notify.pending.len();
    if count != s.ui.notify.badge {
        s.ui.notify.badge = count;
        os::set_badge(count);
    }
}

/// The main app, available to native notification callbacks while its window is closed.
static WINDOW: std::sync::Mutex<Option<rune::AppHandle<App>>> = std::sync::Mutex::new(None);

pub fn set_window(handle: rune::AppHandle<App>) {
    if let Ok(mut window) = WINDOW.lock() {
        *window = Some(handle);
    }
    #[cfg(target_os = "macos")]
    if !rune::is_headless() {
        os::listen();
    }
}

/// Electron's `windows.reveal`: show, restore and focus the main window.
pub fn reveal_window() {
    if let Some(app) = WINDOW.lock().ok().and_then(|window| window.clone()) {
        app.open();
    }
}

/// Windows clicks arrive as `click_link` launches instead.
#[cfg_attr(windows, allow(dead_code))]
fn clicked(id: String) {
    if let Some(app) = WINDOW.lock().ok().and_then(|window| window.clone()) {
        app.activate(String::new());
        app.update(move |s, _| s.ui.notify.clicked = Some(id.clone()));
    }
}

/// The link a Windows toast launches when clicked, `s5code://notification?target=<id>`: Windows
/// hands it to the registered protocol handler, so a click from Action Center reaches this app
/// however long ago the toast showed, even after a restart.
pub fn click_link(id: &str) -> String {
    let target: String = s5_net::url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
    format!("s5code://notification?target={target}")
}

/// A notification link's target, the id the notification was posted with.
pub fn link_target(url: &str) -> Option<String> {
    let parsed = s5_net::url::Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "s5code" || parsed.host_str() != Some("notification") || !matches!(parsed.path(), "" | "/") {
        return None;
    }
    parsed.query_pairs().find(|(k, _)| k == "target").map(|(_, v)| v.into_owned()).filter(|v| !v.is_empty())
}

/// A clicked notification's link: open its target once its environment is ready.
pub fn open_link_target(s: &mut App, id: String) {
    s.ui.notify.clicked = Some(id);
}

fn open_target(s: &mut App, id: &str) {
    if let Some(url) = id.strip_prefix(crate::pages::pr_guide::NOTIFICATION) {
        crate::pages::pr_guide::open_guide(s, url);
    } else if let Some((key, thread)) = id.split_once('\u{1f}') {
        crate::shell::sidebar::open_environment_thread(s, key, thread);
    } else {
        // Existing macOS notifications may still carry an unqualified thread id.
        crate::shell::sidebar::open_thread(s, id);
    }
}

pub fn shutdown() {
    if !rune::is_headless() {
        os::shutdown();
    }
}

/// The notification sound for something other than a thread (a review guide run settling).
pub fn sound(s: &mut App, kind: Kind) {
    if has_sound(mode(s)) {
        play_sound(s, kind);
    }
}

/// A desktop notification for something other than a thread; a click hands `id` back here.
pub fn desktop(s: &App, title: &str, body: &str, id: &str) {
    if has_desktop(mode(s)) {
        os::notify(title, body, id);
    }
}

pub fn poll(s: &mut App) -> bool {
    poll_click(s) | observe(s)
}

fn poll_click(s: &mut App) -> bool {
    let Some(clicked) = s.ui.notify.clicked.as_deref() else { return false };
    if let Some((key, _)) = clicked.split_once('\u{1f}')
        && !crate::env::source(s, key).is_some_and(|source| source.state().shell_ready)
    {
        if !crate::env::keys(s).iter().any(|known| known == key) {
            s.ui.notify.clicked = None;
        }
        return false;
    }
    if let Some(target) = s.ui.notify.clicked.take() {
        open_target(s, &target);
    }
    true
}

fn observe(s: &mut App) -> bool {
    let seen = seen(s);
    if seen.is_some() && seen == s.ui.notify.seen {
        return false;
    }
    s.ui.notify.seen = seen;
    let mode = mode(s).to_string();
    if s.ui.notify.applied_mode.as_deref() != Some(mode.as_str()) {
        s.ui.notify.applied_mode = Some(mode.clone());
        clear_pending(s);
    }
    // Notifications off: forget everything, so turning them on starts from the current state.
    if mode == "off" && !in_app(s) {
        s.ui.notify.watched.clear();
        return false;
    }
    let (hidden, hiding) = crate::shell::sidebar::tag_hidden(s);
    let live = hiding.then(|| s.state().threads.iter().map(|row| {
        logic::thread_key(&crate::env::of(s, row), crate::data::s(row, "id"))
    }).collect::<HashSet<_>>());
    let changed = close_hidden(s, &hidden, live.as_ref());
    let keys = crate::env::keys(s);
    s.ui.notify.watched.retain(|k, _| keys.contains(k));
    // The focused environment also holds the other environments' copied rows; those are theirs.
    let own = |r: &&serde_json::Value| r.get(crate::env::TAG).is_none();
    // Worked out again only when some environment's shell rows change.
    let requests = {
        type Stamp = (Vec<(String, crate::data::Same<s5_net::model::Shell>)>, HashMap<String, String>);
        thread_local! {
            static CACHE: std::cell::RefCell<Option<(Stamp, HashMap<String, logic::ChildRequest>)>> = const { std::cell::RefCell::new(None) };
        }
        let ids = crate::shell::sidebar::env_keys(s);
        let shells = keys.iter().filter_map(|key| crate::env::source(s, key).map(|src| (key.clone(), crate::data::Same(src.state().shell())))).collect();
        crate::data::memo(&CACHE, (shells, ids.clone()), || {
            let rows: Vec<(&str, &serde_json::Value)> = keys
                .iter()
                .filter_map(|key| crate::env::source(s, key).map(|src| (key, src.state())))
                .flat_map(|(key, st)| st.threads.iter().filter(own).map(move |r| (key.as_str(), r)))
                .collect();
            logic::child_requests(&rows, &ids)
        })
    };
    let mut presented = vec![];
    for key in keys {
        let mut watched = s.ui.notify.watched.remove(&key).unwrap_or_default();
        // A task delegated elsewhere can flag a thread here without this shell changing.
        let mut flags: Vec<(String, logic::ChildRequest)> = requests.iter().filter(|(k, _)| k.starts_with(&logic::thread_key(&key, ""))).map(|(k, v)| (k.clone(), *v)).collect();
        flags.sort_by(|a, b| a.0.cmp(&b.0));
        // A reconnecting shell keeps its last observations, as the web's `reconnecting` entry does.
        if let Some(st) = crate::env::source(s, &key).map(|src| src.state())
            && st.shell_ready
            && (watched.revision != Some(st.shell_revision) || watched.flags != flags)
        {
            watched.revision = Some(st.shell_revision);
            watched.flags = flags;
            let mut next = HashMap::new();
            for row in st.threads.iter().chain(st.archived.iter()).filter(own) {
                let child = requests.get(&logic::thread_key(&key, crate::data::s(row, "id"))).copied();
                let (thread, status, observation) = observe_row(row, child);
                // Subagents and side chats surface on their parent.
                if thread.hidden {
                    continue;
                }
                let quiet = row["latestRunStopRequested"] == true;
                if let Some(kind) = watched.gate.observe(&thread.id, watched.previous.get(&thread.id), &observation, thread.archived, quiet)
                    && !hidden.contains(&logic::thread_key(&key, &thread.id))
                {
                    presented.push((key.clone(), thread.id.clone(), thread.title.clone(), status, kind));
                }
                next.insert(thread.id, observation);
            }
            watched.gate.retain(&next.keys().cloned().collect());
            watched.previous = next;
        }
        s.ui.notify.watched.insert(key, watched);
    }
    let changed = changed || !presented.is_empty();
    for (environment, id, title, status, kind) in presented {
        present(s, &environment, &id, title, status, kind);
    }
    changed
}

fn close_hidden(s: &mut App, hidden: &HashSet<String>, live: Option<&HashSet<String>>) -> bool {
    let hide = |key: &str| hidden.contains(key) || live.is_some_and(|live| !live.contains(key));
    let changed = crate::shell::toast::close_notifications(s, hide);
    let ui = &mut s.ui.notify;
    let mut closed = Vec::new();
    ui.pending.retain(|key| {
        if hide(key) {
            closed.push(key.clone());
            false
        } else {
            true
        }
    });
    if !closed.is_empty() {
        os::withdraw(&closed);
        sync_badge(s);
    }
    changed || !closed.is_empty()
}

fn title_for(kind: Kind, status: Status) -> &'static str {
    match (kind, status) {
        (Kind::Completion, _) => "Thread completed",
        (_, Status::Approval) => "Approval needed",
        (_, Status::Limited) => "Usage limit reached",
        (_, Status::Failed) => "Thread failed",
        (_, Status::Request) => "Guest request",
        _ => "Input needed",
    }
}

fn present(s: &mut App, environment: &str, id: &str, description: String, status: Status, kind: Kind) {
    let title = title_for(kind, status);
    let mode = mode(s).to_string();
    if has_sound(&mode) {
        play_sound(s, kind);
    }
    let active = s.ui.env.active == environment && matches!(&s.route, Route::Thread(open) if open == id);
    let focused = !s.ui.notify.background;
    if in_app(s) && focused && !active {
        toast(s, environment, id, title, description, kind, status);
        return;
    }
    if !has_desktop(&mode) || focused {
        return;
    }
    let key = logic::thread_key(environment, id);
    os::notify(title, &description, &key);
    let ui = &mut s.ui.notify;
    ui.pending.retain(|p| p != &key);
    ui.pending.push(key);
    sync_badge(s);
}

fn play_sound(s: &mut App, kind: Kind) {
    let sounds = s.ui.notify.sounds.get_or_insert_with(sounds);
    sounds[if kind == Kind::Completion { 0 } else { 1 }].play();
}

fn sounds() -> [sound::Sound; 2] {
    [
        sound::Sound::new("notification-completion.mp3", include_bytes!("../assets/notification-completion.mp3")),
        sound::Sound::new("notification-input.mp3", include_bytes!("../assets/notification-input.mp3")),
    ]
}

/// The in-app notification, a toast in the app's stack as web's coordinator raises it.
fn toast(s: &mut App, environment: &str, id: &str, title: &'static str, description: String, kind: Kind, status: Status) {
    use crate::shell::toast::{self as stack, Tone};
    let (glyph, tone): (&'static rune::Icon, Tone) = match (kind, status) {
        (Kind::Completion, _) => (&icons::CIRCLE_CHECK, Tone::Success),
        (_, Status::Approval) => (&icons::SHIELD_QUESTION_MARK, Tone::Warning),
        (_, Status::Limited) => (&icons::CIRCLE_ALERT, Tone::Warning),
        (_, Status::Failed) => (&icons::CIRCLE_ALERT, Tone::Destructive),
        _ => (&icons::MESSAGE_CIRCLE_QUESTION_MARK, Tone::Info),
    };
    let level = match (kind, status) {
        (Kind::Completion, _) => stack::Kind::Success,
        (_, Status::Failed) => stack::Kind::Error,
        _ => stack::Kind::Warning,
    };
    let mut toast = stack::Toast::new(title, Some(&description), level);
    toast.lead = Some((glyph, tone));
    toast.hide_copy = true;
    toast.notification_key = Some(logic::thread_key(environment, id));
    let (environment, thread, at) = (environment.to_owned(), id.to_owned(), stack::next_id(s));
    toast.actions = vec![(
        "Open thread".into(),
        true,
        std::rc::Rc::new(move |s: &mut App, _: &mut Tx| {
            stack::close(s, at);
            crate::shell::sidebar::open_environment_thread(s, &environment, &thread);
        }),
    )];
    stack::add(s, toast, Some(stack::TIMEOUT_MS));
}

/// Desktop notifications and the unread badge. macOS posts through Notification Center when the
/// app runs from its bundle (else `osascript`, which can't report clicks) and badges the Dock tile;
/// Linux uses the D-Bus session; Windows shows a PowerShell toast that launches `click_link`, and
/// the taskbar button's overlay icon.
mod os {
    /// macOS hands a clicked notification's thread back from any thread.
    #[cfg(target_os = "macos")]
    pub fn listen() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            rune_mac::notify::on_click(|click| {
                if let Some(thread) = click.get("thread") {
                    super::clicked(thread.to_owned());
                }
            })
        });
    }

    pub fn withdraw(threads: &[String]) {
        #[cfg(target_os = "linux")]
        super::linux::withdraw(threads);
        #[cfg(not(target_os = "linux"))]
        {
            let ids: Vec<&str> = threads.iter().map(String::as_str).collect();
            rune_mac::notify::remove(&ids);
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) use super::linux::{notify, set_badge};

    #[cfg(not(target_os = "linux"))]
    pub fn notify(title: &str, body: &str, thread: &str) {
        // A click launches the toast's protocol link rather than an event in the PowerShell that
        // showed it, so it still opens the thread from Action Center after that process is gone.
        if cfg!(target_os = "windows") {
            let (title, body, launch) = (title.to_owned(), body.to_owned(), super::click_link(thread));
            std::thread::spawn(move || {
                let mut command = std::process::Command::new("powershell");
                command.args(["-NoProfile", "-NonInteractive", "-Command", WINDOWS_TOAST]).env("S5_TOAST_TITLE", &title).env("S5_TOAST_BODY", &body).env("S5_TOAST_LAUNCH", &launch);
                command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
                #[cfg(windows)]
                std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
                if let Ok(mut child) = command.spawn() {
                    let _ = child.wait();
                }
            });
            return;
        }
        if rune_mac::notify::available() {
            rune_mac::notify::post(&rune_mac::notify::Notification::new(thread, title).body(body).info("thread", thread));
            return;
        }
        if cfg!(target_os = "macos") {
            let quote = |v: &str| format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""));
            let script = format!("display notification {} with title {}", quote(body), quote(title));
            std::thread::spawn(move || {
                let _ = std::process::Command::new("osascript").arg("-e").arg(script)
                    .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null()).status();
            });
        }
    }

    #[cfg(target_os = "macos")]
    pub fn set_badge(count: usize) {
        use std::ffi::{CString, c_char, c_void};
        #[link(name = "objc")]
        unsafe extern "C" {
            fn objc_getClass(name: *const c_char) -> *mut c_void;
            fn sel_registerName(name: *const c_char) -> *mut c_void;
            fn objc_msgSend();
        }
        type Send0 = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
        type Send1 = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> *mut c_void;
        // SAFETY: AppKit is loaded by the window; these are the documented NSApplication,
        // NSDockTile and NSString selectors, called on the main thread with matching signatures.
        unsafe {
            let send0: Send0 = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send1: Send1 = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let app = send0(objc_getClass(c"NSApplication".as_ptr()), sel_registerName(c"sharedApplication".as_ptr()));
            if app.is_null() {
                return;
            }
            let tile = send0(app, sel_registerName(c"dockTile".as_ptr()));
            if tile.is_null() {
                return;
            }
            let label = if count == 0 {
                std::ptr::null_mut()
            } else {
                let value = CString::new(count.to_string()).expect("digits");
                send1(objc_getClass(c"NSString".as_ptr()), sel_registerName(c"stringWithUTF8String:".as_ptr()), value.as_ptr().cast())
            };
            send1(tile, sel_registerName(c"setBadgeLabel:".as_ptr()), label.cast_const());
        }
    }

    /// The toast template, filled from the environment so no text is parsed as script. It posts as
    /// PowerShell, the one app id Windows accepts unregistered, with protocol activation: a click
    /// opens `S5_TOAST_LAUNCH` through the app's registered `s5code:` handler.
    pub(super) const WINDOWS_TOAST: &str = "[void][Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime];\
        $x=[Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02);\
        $t=$x.GetElementsByTagName('text');[void]$t.Item(0).AppendChild($x.CreateTextNode($env:S5_TOAST_TITLE));\
        [void]$t.Item(1).AppendChild($x.CreateTextNode($env:S5_TOAST_BODY));\
        $r=$x.GetElementsByTagName('toast').Item(0);$r.SetAttribute('activationType','protocol');$r.SetAttribute('launch',$env:S5_TOAST_LAUNCH);\
        $n=[Windows.UI.Notifications.ToastNotification]::new($x);\
        [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show($n)";

    pub fn shutdown() {
        #[cfg(target_os = "linux")]
        super::linux::shutdown();
        #[cfg(not(target_os = "linux"))]
        set_badge(0);
    }

    /// Electron's `setOverlayIcon`: web's red count badge on the taskbar button, cleared at zero.
    #[cfg(windows)]
    pub fn set_badge(count: usize) {
        let icon = (count > 0).then(|| icon_resource(&badge_pixels(count), BADGE_SIDE));
        let label = if count > 0 { format!("{count} threads with new notifications") } else { String::new() };
        let label: Vec<u16> = label.encode_utf16().chain([0]).collect();
        let _ = crate::desktop::with_window(|window| {
            window.with_raw_handle(|handle| {
                let rune::raw_window_handle::RawWindowHandle::Win32(h) = handle.as_raw() else { return };
                // SAFETY: on the UI thread, with the live window's HWND and a NUL-terminated label.
                unsafe { taskbar::set_overlay(h.hwnd.get(), icon.as_deref(), BADGE_SIDE as i32, &label) };
            })
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    pub fn set_badge(_count: usize) {}

    pub(super) const BADGE_SIDE: usize = 32;
    /// 3×5 digits, a row's three bits left to right.
    const DIGITS: [[u8; 5]; 10] = [
        [0b111, 0b101, 0b101, 0b101, 0b111],
        [0b010, 0b110, 0b010, 0b010, 0b111],
        [0b111, 0b001, 0b111, 0b100, 0b111],
        [0b111, 0b001, 0b111, 0b001, 0b111],
        [0b101, 0b101, 0b111, 0b001, 0b001],
        [0b111, 0b100, 0b111, 0b001, 0b111],
        [0b111, 0b100, 0b111, 0b101, 0b111],
        [0b111, 0b001, 0b010, 0b010, 0b010],
        [0b111, 0b101, 0b111, 0b101, 0b111],
        [0b111, 0b101, 0b111, 0b001, 0b111],
    ];
    const PLUS: [u8; 5] = [0b000, 0b010, 0b111, 0b010, 0b000];

    /// Web's `setNotificationBadge` canvas as RGBA: a #e5484d disc with the count in white, "9+"
    /// past nine.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn badge_pixels(count: usize) -> Vec<u8> {
        let side = BADGE_SIDE;
        let glyphs = if count > 9 { vec![DIGITS[9], PLUS] } else { vec![DIGITS[count]] };
        let scale = if glyphs.len() > 1 { 3 } else { 4 };
        let (width, height) = ((glyphs.len() * 4 - 1) * scale, 5 * scale);
        let (left, top) = ((side - width) / 2, (side - height) / 2);
        let (center, radius) = (side as f32 / 2.0, side as f32 * 28.0 / 64.0);
        let mut out = vec![0u8; side * side * 4];
        for y in 0..side {
            for x in 0..side {
                let distance = ((x as f32 + 0.5 - center).powi(2) + (y as f32 + 0.5 - center).powi(2)).sqrt();
                let coverage = (radius - distance + 0.5).clamp(0.0, 1.0);
                if coverage == 0.0 {
                    continue;
                }
                let ink = (left..left + width).contains(&x) && (top..top + height).contains(&y) && {
                    let (column, row) = ((x - left) / scale, (y - top) / scale);
                    column % 4 != 3 && glyphs[column / 4][row] >> (2 - column % 4) & 1 == 1
                };
                let i = (y * side + x) * 4;
                let rgb: [u8; 3] = if ink { [255, 255, 255] } else { [0xe5, 0x48, 0x4d] };
                out[i..i + 3].copy_from_slice(&rgb);
                out[i + 3] = (coverage * 255.0).round() as u8;
            }
        }
        out
    }

    /// RGBA as an icon resource for `CreateIconFromResourceEx`: a 32-bit DIB, bottom-up BGRA,
    /// then an all-clear AND mask so alpha alone decides.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn icon_resource(rgba: &[u8], side: usize) -> Vec<u8> {
        let mask = side * side.div_ceil(32) * 4;
        let mut out = Vec::with_capacity(40 + rgba.len() + mask);
        for value in [40, side as u32, 2 * side as u32] {
            out.extend(value.to_le_bytes());
        }
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        // No compression, size, resolution or palette.
        out.extend([0u8; 24]);
        for row in rgba.chunks_exact(side * 4).rev() {
            for p in row.chunks_exact(4) {
                out.extend([p[2], p[1], p[0], p[3]]);
            }
        }
        out.resize(out.len() + mask, 0);
        out
    }

    /// `ITaskbarList3::SetOverlayIcon`, called through its vtable.
    #[cfg(windows)]
    mod taskbar {
        use std::ffi::c_void;

        #[repr(C)]
        struct Guid(u32, u16, u16, [u8; 8]);
        const CLSID_TASKBAR_LIST: Guid = Guid(0x56FD_F344, 0xFD6D, 0x11D0, [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90]);
        const IID_TASKBAR_LIST3: Guid = Guid(0xEA1A_FB91, 0x9E28, 0x4B86, [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF]);
        // IUnknown (0-2), ITaskbarList (3-7), ITaskbarList2 (8), then ITaskbarList3's own.
        const RELEASE: usize = 2;
        const HR_INIT: usize = 3;
        const SET_OVERLAY_ICON: usize = 18;

        #[link(name = "ole32")]
        unsafe extern "system" {
            fn CoInitializeEx(reserved: *const c_void, model: u32) -> i32;
            fn CoUninitialize();
            fn CoCreateInstance(clsid: *const Guid, outer: *mut c_void, context: u32, iid: *const Guid, out: *mut *mut c_void) -> i32;
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateIconFromResourceEx(bits: *const u8, size: u32, icon: i32, version: u32, cx: i32, cy: i32, flags: u32) -> *mut c_void;
            fn DestroyIcon(icon: *mut c_void) -> i32;
        }

        /// # Safety
        /// `hwnd` is a live top-level window and `label` ends in NUL.
        pub unsafe fn set_overlay(hwnd: isize, icon: Option<&[u8]>, side: i32, label: &[u16]) {
            unsafe {
                // Apartment-threaded, as winit's OLE setup already made the UI thread.
                let initialized = CoInitializeEx(std::ptr::null(), 0x2) >= 0;
                let mut list: *mut c_void = std::ptr::null_mut();
                if CoCreateInstance(&CLSID_TASKBAR_LIST, std::ptr::null_mut(), 0x1, &IID_TASKBAR_LIST3, &mut list) >= 0 && !list.is_null() {
                    let vtable = *(list as *const *const usize);
                    let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtable.add(RELEASE));
                    let hr_init: unsafe extern "system" fn(*mut c_void) -> i32 = std::mem::transmute(*vtable.add(HR_INIT));
                    let set: unsafe extern "system" fn(*mut c_void, isize, *mut c_void, *const u16) -> i32 = std::mem::transmute(*vtable.add(SET_OVERLAY_ICON));
                    if hr_init(list) >= 0 {
                        let icon = icon.map_or(std::ptr::null_mut(), |bits| CreateIconFromResourceEx(bits.as_ptr(), bits.len() as u32, 1, 0x0003_0000, side, side, 0));
                        set(list, hwnd, icon, label.as_ptr());
                        if !icon.is_null() {
                            DestroyIcon(icon);
                        }
                    }
                    release(list);
                }
                if initialized {
                    CoUninitialize();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data;
    use serde_json::json;

    /// A pass over live environments is skipped only while nothing it reads moved.
    #[test]
    fn an_observation_is_skipped_only_while_the_live_rows_and_settings_hold() {
        let mut s = App::new();
        assert!(seen(&s).is_none(), "FAILED: fixture rows change in place, so they are always observed");
        let mut net = s5_net::Net::offline();
        *net.state_mut() = s.state().clone();
        s.src = data::Source::Live(net);
        let first = seen(&s);
        assert!(first.is_some() && seen(&s) == first, "FAILED: unchanged live rows read the same");
        s.src.net().expect("live").state_mut().shell_revision += 1;
        assert!(seen(&s) != first, "FAILED: a shell change is observed");
        let first = seen(&s);
        s.client_settings.values.insert("notificationMode".into(), json!("notifications"));
        assert!(seen(&s) != first, "FAILED: a mode change is observed");
    }

    #[test]
    fn notifications_with_the_same_thread_id_keep_their_environment() {
        let mut app = App::new();
        let local = app.ui.env.active.clone();
        crate::env::park(&mut app, "remote", data::Source::Fixture(data::empty_state()));
        app.route = Route::Thread("t".into());
        app.client_settings.values.insert("inAppNotificationsEnabled".into(), json!(true));
        app.client_settings.values.insert("notificationMode".into(), json!("off"));
        present(&mut app, &local, "t", "Local".into(), Status::Ready, Kind::Completion);
        assert!(crate::shell::toast::newest(&app).is_none());
        present(&mut app, "remote", "t", "Remote".into(), Status::Ready, Kind::Completion);
        let toast = crate::shell::toast::newest(&app).unwrap();
        assert_eq!(toast.notification_key, Some(logic::thread_key("remote", "t")));
        let open = toast.actions[0].2.clone();
        open(&mut app, &mut Tx::default());
        assert_eq!(app.ui.env.active, "remote");
        assert_eq!(app.route, Route::Thread("t".into()));

        open_target(&mut app, &logic::thread_key(&local, "t"));
        assert_eq!(app.ui.env.active, local);
        assert_eq!(app.route, Route::Thread("t".into()));
    }

    #[test]
    fn a_native_click_can_arrive_before_the_thread_shell_loads() {
        let mut s = App::new();
        s.ui.env.saved.push(crate::env::Saved {
            id: "remote".into(), label: "Remote".into(), base: "https://remote.example".into(), bearer: String::new(),
        });
        crate::env::park(&mut s, "remote", data::Source::Fixture(data::empty_state()));
        s.ui.notify.clicked = Some(logic::thread_key("remote", "message"));
        assert!(!poll_click(&mut s));
        let Some(data::Source::Fixture(remote)) = crate::env::source_mut(&mut s, "remote") else { panic!() };
        remote.shell_ready = true;
        remote.threads.push(json!({"id": "message"}));
        assert!(poll_click(&mut s));
        assert_eq!(s.ui.env.active, "remote");
        assert_eq!(s.route, Route::Thread("message".into()));
        assert!(s.ui.notify.clicked.is_none());
    }

    #[test]
    fn tag_filter_dismisses_hidden_and_no_longer_live_thread_toasts() {
        let mut app = App::new();
        let local = app.ui.env.active.clone();
        for (environment, id) in [(&local[..], "t"), ("remote", "t"), (&local[..], "gone")] {
            toast(&mut app, environment, id, "Thread completed", format!("{environment}/{id}"), Kind::Completion, Status::Ready);
        }
        let hidden = HashSet::from([logic::thread_key(&local, "t")]);
        let live = HashSet::from([logic::thread_key(&local, "t"), logic::thread_key("remote", "t")]);
        assert!(close_hidden(&mut app, &hidden, Some(&live)));
        assert_eq!(crate::shell::toast::titles(&app), vec![("Thread completed".into(), Some("remote/t".into()))]);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[test]
    fn the_notification_sounds_open() {
        for clip in sounds() {
            assert!(clip.duration().is_some_and(|d| d > 0.1), "{:?}", clip.duration());
        }
    }

    #[test]
    fn the_windows_badge_draws_webs_disc_and_count_as_an_icon() {
        let side = os::BADGE_SIDE;
        let at = |pixels: &[u8], x: usize, y: usize| pixels[(y * side + x) * 4..][..4].to_vec();
        let one = os::badge_pixels(1);
        assert_eq!(at(&one, 0, 0), [0, 0, 0, 0], "outside the disc is clear");
        assert_eq!(at(&one, 16, 4), [0xe5, 0x48, 0x4d, 255], "the disc is web's red");
        // "1" at 4x from (10, 6): its stem is the middle column, its foot the full bottom row.
        assert_eq!(at(&one, 15, 8), [255, 255, 255, 255]);
        assert_eq!(at(&one, 11, 8)[..3], [0xe5, 0x48, 0x4d], "left of the stem's top is disc");
        assert_eq!(at(&one, 11, 24), [255, 255, 255, 255]);
        let many = os::badge_pixels(12);
        assert_ne!(many, os::badge_pixels(9), "past nine reads 9+");
        assert_eq!(many, os::badge_pixels(40));

        let icon = os::icon_resource(&one, side);
        assert_eq!(icon.len(), 40 + side * side * 4 + side * 4);
        assert_eq!(icon[..16], [40, 0, 0, 0, 32, 0, 0, 0, 64, 0, 0, 0, 1, 0, 32, 0], "a 32-bit DIB twice as tall, for its AND mask");
        let disc_top_stored_near_the_end = 40 + (side - 4) * side * 4 + 16 * 4;
        assert_eq!(icon[disc_top_stored_near_the_end..][..4], [0x4d, 0x48, 0xe5, 255], "rows bottom-up, BGRA");
        assert!(icon[40 + side * side * 4..].iter().all(|b| *b == 0));
    }

    #[test]
    fn a_toast_click_link_carries_the_notification_target_back() {
        for id in ["thread-1", "box\u{1f}thread-2", "pull-request-guide:https://github.com/acme/app/pull/7?x=1&y=2"] {
            let link = click_link(id);
            assert!(link.starts_with("s5code://notification?target="), "{link}");
            assert_eq!(link_target(&link).as_deref(), Some(id));
        }
        assert_eq!(link_target("s5code://notification"), None);
        assert_eq!(link_target("s5code://new?target=x"), None);
        assert_eq!(link_target("https://notification?target=x"), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_toast_script_parses() {
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", "$null=[scriptblock]::Create($env:S5_TOAST_SCRIPT); 'parsed'"])
            .env("S5_TOAST_SCRIPT", os::WINDOWS_TOAST)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "parsed", "{}", String::from_utf8_lossy(&out.stderr));
    }

    fn obs(attention: Option<&str>, completed_at: Option<i64>) -> Observation {
        Observation { attention: attention.map(str::to_string), settled: completed_at.is_some(), completed_at }
    }

    #[test]
    fn the_gate_notifies_each_completion_once_and_never_on_first_sight() {
        let mut gate = Gate::default();
        assert_eq!(gate.observe("t", None, &obs(None, Some(10)), false, false), None);
        let seen = obs(None, Some(10));
        assert_eq!(gate.observe("t", Some(&seen), &seen, false, false), None);
        let working = obs(None, None);
        assert_eq!(gate.observe("t", Some(&seen), &working, false, false), None);
        assert_eq!(gate.observe("t", Some(&working), &obs(None, Some(20)), false, false), Some(Kind::Completion));
        assert_eq!(gate.observe("t", Some(&obs(None, Some(20))), &obs(None, Some(20)), false, false), None);
        // A stopped run settles quietly; archived threads never notify.
        assert_eq!(gate.observe("t", Some(&working), &obs(None, Some(30)), false, true), None);
        assert_eq!(gate.observe("t", Some(&working), &obs(Some("r:Input"), None), true, false), None);
    }

    #[test]
    fn the_gate_notifies_when_a_new_request_arrives() {
        let mut gate = Gate::default();
        let working = obs(None, None);
        assert_eq!(gate.observe("t", Some(&working), &obs(Some("r1:Approval"), None), false, false), Some(Kind::Input));
        let asking = obs(Some("r1:Approval"), None);
        assert_eq!(gate.observe("t", Some(&asking), &asking, false, false), None);
        assert_eq!(gate.observe("t", Some(&asking), &obs(Some("r1:Input"), None), false, false), Some(Kind::Input));
    }

    #[test]
    fn rows_map_to_attention_and_settled_completion() {
        let base = json!({"id": "t", "latestRunId": "r1", "updatedAt": "2026-01-01T00:00:10.000Z"});
        let mut done = base.clone();
        done["status"] = json!("completed");
        done["latestRunCompletedAt"] = json!("2026-01-01T00:00:09.000Z");
        let (_, status, o) = observe_row(&done, None);
        assert_eq!(status, Status::Ready);
        assert!(o.settled && o.attention.is_none());
        assert_eq!(o.completed_at, data::iso_ms("2026-01-01T00:00:09.000Z"));
        let mut asking = base.clone();
        asking["status"] = json!("running");
        asking["pendingRuntimeRequest"] = json!({"kind": "user_input"});
        let (_, status, o) = observe_row(&asking, None);
        assert_eq!(status, Status::Input);
        assert_eq!(o.attention.as_deref(), Some("r1:Input"));
        let mut failed = base;
        failed["status"] = json!("failed");
        let (_, status, o) = observe_row(&failed, None);
        assert_eq!(status, Status::Failed);
        assert_eq!(title_for(Kind::Input, status), "Thread failed");
        assert!(!o.settled);
        // A parent whose subagent waits on an approval asks for attention itself, as on web.
        let (_, status, o) = observe_row(&done, Some(logic::ChildRequest::Approval));
        assert_eq!(status, Status::Approval);
        assert_eq!(o.attention.as_deref(), Some("r1:Approval"));
        assert!(!o.settled);
    }

    /// One replay turn's `thread.updated` rows, as a server streamed them on `orchestration.subscribeShell`.
    fn turn(id: &str, run: &str, done_at: &str) -> Vec<serde_json::Value> {
        let row = |status: &str, activity: Option<&str>, done: bool| {
            json!({
                "id": id, "projectId": "p", "title": format!("Title {id}"), "lineage": {}, "archivedAt": null,
                "latestRunId": run, "activeRunId": if done || status == "waiting" { json!(null) } else { json!(run) },
                "status": status, "activityRunStatus": activity, "latestRunCompletedAt": if done { json!(done_at) } else { json!(null) },
                "latestRunStopRequested": false, "pendingRuntimeRequest": null, "pendingBackgroundTasks": [],
                "activeProviderThreadId": "provider-thread:1", "updatedAt": done_at,
            })
        };
        vec![row("starting", Some("starting"), false), row("running", Some("running"), false), row("waiting", Some("waiting"), false), row("completed", None, true)]
    }

    #[test]
    fn a_finished_turn_toasts_once_on_every_environment_even_when_the_focused_one_drops() {
        let mut s = App::new();
        s.client_settings.values.insert("inAppNotificationsEnabled".into(), json!(true));
        let mut local = data::empty_state();
        local.shell_ready = true;
        s.src = data::Source::Fixture(local);
        let titles = |s: &App| crate::shell::toast::titles(s).into_iter().map(|(t, d)| (t, d.unwrap_or_default())).collect::<Vec<_>>();
        let here = |s: &mut App, row: &serde_json::Value| {
            if let data::Source::Fixture(st) = &mut s.src {
                st.threads.retain(|t| t["id"] != row["id"]);
                st.threads.push(row.clone());
                st.shell_revision += 1;
            }
            observe(s);
        };

        for row in turn("t1", "run:1", "2026-11-11T17:56:04.759Z") {
            here(&mut s, &row);
        }
        assert_eq!(titles(&s), [("Thread completed".to_string(), "Title t1".to_string())]);
        here(&mut s, &turn("t1", "run:1", "2026-11-11T17:56:04.759Z")[3]);
        assert_eq!(titles(&s).len(), 1, "each completion notifies once");

        // A thread on a parked environment finishing while this machine is focused.
        s.ui.env.saved.push(crate::env::Saved { id: "box".into(), label: "Box".into(), base: "https://box.example".into(), bearer: String::new() });
        let mut remote = data::empty_state();
        remote.shell_ready = true;
        crate::env::park(&mut s, "box", data::Source::Fixture(remote));
        for row in turn("t2", "run:2", "2026-11-11T17:57:00.000Z") {
            let Some(data::Source::Fixture(st)) = crate::env::source_mut(&mut s, "box") else { panic!("parked") };
            st.threads = vec![row];
            st.shell_revision += 1;
            crate::env::drain(&mut s);
            observe(&mut s);
        }
        assert_eq!(titles(&s)[1], ("Thread completed".to_string(), "Title t2".to_string()));

        // The thread on screen never toasts (`present`'s active-thread check).
        s.route = Route::Thread("t1".into());
        for row in turn("t1", "run:3", "2026-11-11T17:58:00.000Z") {
            here(&mut s, &row);
        }
        assert_eq!(titles(&s).len(), 2);

        // In the background, toasts give way to desktop notifications, which this mode leaves off.
        s.route = Route::Home { project_id: None };
        window_focus(&mut s, false);
        for row in turn("t1", "run:4", "2026-11-11T17:59:00.000Z") {
            here(&mut s, &row);
        }
        assert_eq!(titles(&s).len(), 2);
        assert!(s.ui.notify.pending.is_empty());

        // The focused remote drops; this machine's threads still notify.
        window_focus(&mut s, true);
        crate::env::switch(&mut s, "box");
        if let data::Source::Fixture(st) = &mut s.src {
            st.shell_ready = false;
            st.conn = s5_net::Conn::Closed("connection lost".into());
        }
        for row in turn("t5", "run:5", "2026-11-11T18:00:00.000Z") {
            let Some(data::Source::Fixture(st)) = crate::env::source_mut(&mut s, crate::env::LOCAL) else { panic!("parked") };
            st.threads.retain(|t| t["id"] != row["id"]);
            st.threads.push(row);
            st.shell_revision += 1;
            observe(&mut s);
        }
        assert_eq!(titles(&s)[2], ("Thread completed".to_string(), "Title t5".to_string()));
    }
}
