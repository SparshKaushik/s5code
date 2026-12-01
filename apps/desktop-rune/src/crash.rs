//! Web's root `errorComponent` (`RootRouteErrorView`): a panic shows "Something went wrong."
//! with Try again, Reload app and Copy error instead of exiting. Drawing, polls, keys and the
//! wheel are caught in place. Element handlers run inside Rune's event loop, which a panic ends,
//! so main relaunches the app with the report and the new window opens on this screen.

use std::backtrace::Backtrace;
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rune::{Cx, El, ScrollSpec, Tx, col, el, icon, row, text};
use serde_json::{Value, json};

use crate::theme::{self, AlphaMul, T, layout};
use crate::{App, Route, icons, kit};

/// `useCopyToClipboard`'s default timeout.
const COPIED_MS: i64 = 2000;
/// The file holding a crash the event loop ended on, for the relaunched app to show.
const CARRIED: &str = "S5CODE_RUNE_CRASH";

struct Crash {
    message: String,
    report: String,
    copied_at: Option<i64>,
    /// It happened in the window frame, so the screen draws without one.
    bare: bool,
}

thread_local! {
    /// Where the last panic on this thread happened, from the hook.
    static PANIC: RefCell<Option<(String, Backtrace)>> = const { RefCell::new(None) };
    static CRASH: RefCell<Option<Crash>> = const { RefCell::new(None) };
    /// The path last drawn, for a panic that ends the event loop.
    static DRAWN: RefCell<String> = const { RefCell::new(String::new()) };
    /// The crash scene's panic, raised inside the guard.
    static SCENE: Cell<bool> = const { Cell::new(false) };
}

/// "Reload app" asked for a new instance once this one has let go of everything.
static RELAUNCH: AtomicBool = AtomicBool::new(false);

/// Records where each panic happened, then prints it as before; shows a crash carried over.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map_or_else(|| "an unknown location".to_owned(), |l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let backtrace = Backtrace::force_capture();
        log_panic(&format!("{}\n{location}\n\n{backtrace}", message(info.payload())));
        let _ = PANIC.try_with(|p| p.try_borrow_mut().map(|mut p| *p = Some((location, backtrace))));
        default(info);
    }));
    if std::fs::metadata(panic_log()).is_ok_and(|m| m.len() > 1024 * 1024) {
        crate::host::rotate_log(&panic_log(), 1);
    }
    if let Some((message, report)) = std::env::var_os(CARRIED).and_then(|path| take_carried(Path::new(&path))) {
        CRASH.with(|c| *c.borrow_mut() = Some(Crash { message, report, copied_at: None, bare: false }));
    }
}

/// Where every panic is kept, on any thread: an app opened from the Finder or the Dock has no
/// terminal to print to, and a relaunch drops the crash it carried once it shows it.
fn panic_log() -> PathBuf {
    crate::host::t3_home().join("userdata/logs/desktop-rune-panic.log")
}

fn log_panic(entry: &str) {
    use std::io::Write;
    let path = panic_log();
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
    if let Ok(mut f) = std::fs::File::options().create(true).append(true).open(&path) {
        let _ = writeln!(f, "=== {} {} {} (thread {thread})\n{entry}\n", crate::shell::palette::add_project::iso_now(), crate::onboarding::app_display_name(), crate::desktop::updates::version());
    }
}

/// `errorMessage`.
fn message(payload: &(dyn std::any::Any + Send)) -> String {
    let said = payload.downcast_ref::<&str>().map(|m| m.to_string()).or_else(|| payload.downcast_ref::<String>().cloned());
    said.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| "An unexpected error occurred.".into())
}

/// `errorReport`: only the route's path, as web keeps query tokens off the clipboard.
fn report(message: &str, place: Option<(String, Backtrace)>, path: &str, time: &str) -> String {
    let details = match place {
        Some((location, backtrace)) => format!("{message}\n    at {location}\n\nstack backtrace:\n{backtrace}"),
        None => message.to_owned(),
    };
    format!("{} {}\nPath: {path}\nTime: {time}\n\n{details}", crate::onboarding::app_display_name(), crate::desktop::updates::version())
}

/// The web path the route would have.
fn path(s: &App) -> String {
    match &s.route {
        Route::Home { .. } => "/".into(),
        Route::Thread(id) => format!("/{}/{id}", s.ui.env.active),
        Route::LinkedThread(target) => format!("/linked/{}/{}/{}", target.via, target.environment, target.thread),
        Route::Settings(page) => format!("/settings/{page}"),
        Route::PullRequests => "/pull-requests".into(),
        Route::Workflows(_) => "/workflows".into(),
        Route::Issues => "/issues".into(),
        Route::Usage => "/usage".into(),
    }
}

fn crashed() -> bool {
    CRASH.with(|c| c.borrow().is_some())
}

/// `f`, or the panic it ended on, with where the hook saw it.
fn attempt<R>(f: impl FnOnce() -> R) -> Result<R, (String, Option<(String, Backtrace)>)> {
    PANIC.with(|p| p.borrow_mut().take());
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| (message(payload.as_ref()), PANIC.with(|p| p.borrow_mut().take())))
}

/// Shows the first crash; a later one only says when the frame failed too.
fn record((message, place): (String, Option<(String, Backtrace)>), path: &str, bare: bool) {
    CRASH.with(|c| {
        let mut c = c.borrow_mut();
        match c.as_mut() {
            Some(crash) => crash.bare |= bare,
            None => {
                let report = report(&message, place, path, &crate::shell::palette::add_project::iso_now());
                *c = Some(Crash { message, report, copied_at: None, bare });
            }
        }
    });
}

/// Draws unless a crash is showing; a panic while drawing becomes the crash shown.
fn catch<R>(path: impl FnOnce() -> String, draw: impl FnOnce() -> R) -> Option<R> {
    if crashed() {
        return None;
    }
    attempt(draw).map_err(|panic| record(panic, &path(), false)).ok()
}

/// "Try again": draw the app again, keeping its state (web's `router.invalidate`).
fn retry() {
    CRASH.with(|c| c.borrow_mut().take());
}

/// The app as `draw` makes it, or the crash screen.
pub fn guard(s: &App, cx: &mut Cx<App>, t: &T, draw: impl FnOnce(&mut Cx<App>) -> El) -> El {
    let drawn = catch(
        || path(s),
        || {
            if SCENE.take() {
                panic!("index out of bounds: the len is 0 but the index is 0");
            }
            draw(cx)
        },
    );
    drawn.unwrap_or_else(|| screen(t))
}

/// The window frame around the app (or around the crash screen), or the screen alone once the
/// frame itself panicked.
pub fn frame(s: &App, cx: &mut Cx<App>, t: &T, draw: impl FnOnce(&mut Cx<App>) -> El) -> El {
    if CRASH.with(|c| c.borrow().as_ref().is_some_and(|c| c.bare)) {
        return screen(t);
    }
    let path = path(s);
    DRAWN.with(|d| {
        if *d.borrow() != path {
            *d.borrow_mut() = path.clone();
        }
    });
    attempt(|| draw(cx)).unwrap_or_else(|panic| {
        record(panic, &path, true);
        screen(t)
    })
}

/// A poll or an input hook; its panic shows the crash screen, and `None` asks for a redraw.
pub fn shield<R>(s: &mut App, f: impl FnOnce(&mut App) -> R) -> Option<R> {
    match attempt(|| f(s)) {
        Ok(done) => Some(done),
        Err(panic) => {
            record(panic, &path(s), false);
            None
        }
    }
}

/// The event loop ended on a panic: its message and report, taken before shutdown runs.
/// Headless scenes fail as before.
pub fn ended(payload: Box<dyn std::any::Any + Send>) -> (String, String) {
    if rune::is_headless() {
        std::panic::resume_unwind(payload);
    }
    let message = message(payload.as_ref());
    let place = PANIC.with(|p| p.borrow_mut().take());
    let path = DRAWN.with(|d| d.borrow().clone());
    let report = report(&message, place, if path.is_empty() { "/" } else { &path }, &crate::shell::palette::add_project::iso_now());
    (message, report)
}

fn write_carried(path: &Path, message: &str, report: &str) -> std::io::Result<()> {
    std::fs::write(path, json!({"message": message, "report": report}).to_string())
}

/// Reads the carried crash once; the file goes with it.
fn take_carried(path: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let _ = std::fs::remove_file(path);
    let value: Value = serde_json::from_str(&text).ok()?;
    Some((value["message"].as_str()?.to_owned(), value["report"].as_str()?.to_owned()))
}

/// This launch's arguments without the prompt links it was opened with, which already opened.
fn relaunch_args(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    args.into_iter().skip(1).filter(|a| !a.to_str().is_some_and(crate::links::is_app_link)).collect()
}

fn launch(carried: Option<&PathBuf>) {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut command = std::process::Command::new(exe);
    command.args(relaunch_args(std::env::args_os()));
    match carried {
        Some(path) => command.env(CARRIED, path),
        None => command.env_remove(CARRIED),
    };
    if let Err(error) = command.spawn() {
        eprintln!("s5code-rune: could not relaunch: {error}");
    }
}

/// Main's last step: the new instance starts once this one dropped its single-instance lock
/// and stopped its servers, so it claims the lock instead of handing its launch back here.
/// After a crash that ended the event loop, it opens on that crash.
pub fn relaunch(ended: Option<(String, String)>) {
    if let Some((message, report)) = ended {
        // A launch that opened on a carried crash and ended on another exits, so a panic at
        // startup can't relaunch forever.
        if std::env::var_os(CARRIED).is_some() {
            return;
        }
        let carried = std::env::temp_dir().join(format!("s5code-rune-crash-{}.json", std::process::id()));
        if write_carried(&carried, &message, &report).is_ok() {
            launch(Some(&carried));
        }
    } else if RELAUNCH.load(Ordering::Relaxed) {
        launch(None);
    }
}

fn copy(tx: &mut Tx) {
    let Some(report) = CRASH.with(|c| c.borrow_mut().as_mut().map(|c| {
        c.copied_at = Some(crate::data::now_ms());
        c.report.clone()
    })) else {
        return;
    };
    tx.copy(report);
    tx.wake_after(std::time::Duration::from_millis(COPIED_MS as u64));
}

/// `StandalonePage` with `StandalonePageHeader`, the actions and the error report.
fn screen(t: &T) -> El {
    let (message, report, copied) = CRASH.with(|c| {
        let c = c.borrow();
        let c = c.as_ref().expect("the crash screen shows a crash");
        (c.message.clone(), c.report.clone(), c.copied_at.is_some_and(|at| crate::data::now_ms() - at < COPIED_MS))
    });
    let wordmark = el().w(12. * 94.3941 / 56.96).h(12.).mb(7.).child(icon(&crate::shell::sidebar::brand::T3_WORDMARK, 12. * 94.3941 / 56.96).color(t.c.foreground).absolute(0., 0.));
    let brand = row()
        .gap(6.)
        .items_end()
        .role("img")
        .label("T3 Code")
        .child(wordmark)
        .child(text("Code").font(theme::weight(theme::TEXT_LG, 500.)).color(t.c.muted_foreground));
    let copy_button = kit::Button::new(if copied { "Copied" } else { "Copy error" })
        .variant("outline")
        .size("sm")
        .icon(if copied { &icons::CHECK } else { &icons::COPY })
        .build(t)
        .on_press_tx(|_: &mut App, tx: &mut Tx| copy(tx));
    let actions = row()
        .mt(20.)
        .gap(8.)
        .flex_wrap()
        .child(kit::Button::new("Try again").size("sm").on_press(|_: &mut App| retry()).build(t))
        .child(kit::Button::new("Reload app").variant("outline").size("sm").build(t).on_press_tx(reload))
        .child(copy_button);
    let report = col()
        .mt(20.)
        .w_full()
        .shrink()
        .min_h(0.)
        .radius(8.)
        .clip_rounded(8.)
        .border(1., t.c.border.alpha_mul(0.7))
        .fill(t.c.background.alpha_mul(0.55))
        .child(text("Error report").font(theme::XS_MEDIUM).color(t.c.muted_foreground).px(12.).py(6.))
        .child(el().w_full().h(1.).fill(t.c.border.alpha_mul(0.7)))
        .child(
            kit::scroll_area(
                "crash-report",
                el().w_full().max_h(256.).fill(t.c.background.alpha_mul(0.8)).scroll(ScrollSpec { stick_bottom: false }).child(
                    text(report).font(theme::MONO_XS).color(t.c.foreground.alpha_mul(0.85)).w_full().wrap_anywhere().px(12.).py(8.),
                ),
                t,
            ),
        );
    let card = col()
        .w_full()
        .max_w(576.)
        .shrink()
        .min_h(0.)
        .radius(16.)
        .padding(24.)
        .fill(t.c.popover)
        .border(1., t.c.contrast_foreground.alpha_mul(0.1))
        .child(brand)
        .child(text("Something went wrong.").font(theme::weight(theme::ts(20., 25., 400.), theme::SEMIBOLD)).color(t.c.foreground).wrap().mt(24.))
        .child(text(message).font(theme::TEXT_SM).color(t.c.muted_foreground).wrap().mt(8.))
        .child(actions)
        .child(report);
    // The app's own drag strip went with what it drew.
    let drag = el().w_full().h(layout::TOPBAR_H).window_drag();
    let page = col().grow(1.).w_full().min_h(0.).center().px(16.).pb(40.).child(card);
    col().key("crash").role("main").grow(1.).w_full().h_full().min_h(0.).fill(t.c.background).child(drag).child(page)
}

/// "Reload app": quits, and main starts a new instance on the way out.
fn reload(s: &mut App, tx: &mut Tx) {
    RELAUNCH.store(true, Ordering::Relaxed);
    crate::shell::quit::menu_quit(s, tx);
}

pub const SCENES: &[(&str, fn(&mut App))] = &[("crash-screen", |s| {
    crate::scene_clock(s);
    SCENE.set(true);
})];

#[cfg(test)]
mod tests {
    use super::*;

    fn boom() -> u8 {
        panic!("the list is empty")
    }

    #[test]
    fn a_panic_while_drawing_shows_until_try_again() {
        retry();
        assert_eq!(catch(|| "/".into(), || 1), Some(1));
        assert_eq!(catch(|| "/settings/general".into(), boom), None);
        let (message, report) = CRASH.with(|c| c.borrow().as_ref().map(|c| (c.message.clone(), c.report.clone()))).expect("the crash is kept");
        assert_eq!(message, "the list is empty");
        assert!(report.contains("\nPath: /settings/general\n") && report.ends_with("the list is empty"), "{report}");
        let mut drew = false;
        assert_eq!(catch(|| "/".into(), || drew = true), None);
        assert!(!drew, "the crash stays up without drawing the app again");
        retry();
        assert_eq!(catch(|| "/".into(), || 2), Some(2));
        assert!(!crashed());
    }

    #[test]
    fn a_panic_without_words_gets_web_fallback() {
        retry();
        assert_eq!(catch(|| "/".into(), || std::panic::panic_any(7)), None::<()>);
        assert_eq!(CRASH.with(|c| c.borrow().as_ref().map(|c| c.message.clone())).as_deref(), Some("An unexpected error occurred."));
        retry();
    }

    #[test]
    fn a_poll_or_key_panic_shows_the_first_crash_and_a_frame_panic_drops_the_frame() {
        retry();
        let mut s = App::new();
        s.route = Route::Usage;
        assert_eq!(shield(&mut s, |_| 3), Some(3));
        assert_eq!(shield(&mut s, |_| -> u8 { panic!("poll broke") }), None);
        assert_eq!(shield(&mut s, |_| -> u8 { panic!("a key broke too") }), None);
        let shown = || CRASH.with(|c| c.borrow().as_ref().map(|c| (c.message.clone(), c.report.contains("\nPath: /usage\n"), c.bare)));
        assert_eq!(shown(), Some(("poll broke".into(), true, false)), "the first crash stays");
        assert_eq!(shield(&mut s, |_| 4), Some(4), "polls still run under the crash screen");
        record(("the frame broke".into(), None), "/", true);
        assert_eq!(shown(), Some(("poll broke".into(), true, true)), "a frame panic draws the screen without the frame");
        retry();
        assert!(!crashed());
    }

    #[test]
    fn a_relaunch_carries_the_crash_and_not_the_prompt_links() {
        let args = ["/opt/s5code/s5code-rune", "s5code://new?prompt=hi", "--verbose", "s5code://threads/env-1/t-1"].map(OsString::from);
        assert_eq!(relaunch_args(args), [OsString::from("--verbose")]);
        let file = std::env::temp_dir().join(format!("s5code-rune-crash-test-{}.json", std::process::id()));
        write_carried(&file, "boom", "S5 Code\nPath: /\n\nboom").unwrap();
        assert_eq!(take_carried(&file), Some(("boom".into(), "S5 Code\nPath: /\n\nboom".into())));
        assert!(!file.exists(), "a crash is shown once");
        assert_eq!(take_carried(&file), None);
    }
}
