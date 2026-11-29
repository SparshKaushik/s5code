//! Web's root `errorComponent` (`RootRouteErrorView`): a panic while drawing the app shows
//! "Something went wrong." with Try again, Reload app and Copy error, instead of exiting. The
//! crash screen stays until Try again; panics in handlers or polls still end the app.

use std::backtrace::Backtrace;
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};

use rune::{Cx, El, ScrollSpec, Tx, col, el, icon, row, text};

use crate::theme::{self, AlphaMul, T, layout};
use crate::{App, Route, icons, kit};

/// `useCopyToClipboard`'s default timeout.
const COPIED_MS: i64 = 2000;

struct Crash {
    message: String,
    report: String,
    copied_at: Option<i64>,
}

thread_local! {
    /// Where the last panic on this thread happened, from the hook.
    static PANIC: RefCell<Option<(String, Backtrace)>> = const { RefCell::new(None) };
    static CRASH: RefCell<Option<Crash>> = const { RefCell::new(None) };
    /// The crash scene's panic, raised inside the guard.
    static SCENE: Cell<bool> = const { Cell::new(false) };
}

/// Records where each panic happened, then prints it as before.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map_or_else(|| "an unknown location".to_owned(), |l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let _ = PANIC.try_with(|p| p.try_borrow_mut().map(|mut p| *p = Some((location, Backtrace::force_capture()))));
        default(info);
    }));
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
        Route::Settings(page) => format!("/settings/{page}"),
        Route::PullRequests => "/pull-requests".into(),
        Route::Usage => "/usage".into(),
    }
}

fn crashed() -> bool {
    CRASH.with(|c| c.borrow().is_some())
}

/// Draws unless a crash is showing; a panic while drawing becomes the crash shown.
fn catch<R>(path: impl FnOnce() -> String, draw: impl FnOnce() -> R) -> Option<R> {
    if crashed() {
        return None;
    }
    PANIC.with(|p| p.borrow_mut().take());
    let payload = match catch_unwind(AssertUnwindSafe(draw)) {
        Ok(drawn) => return Some(drawn),
        Err(payload) => payload,
    };
    let message = message(payload.as_ref());
    let place = PANIC.with(|p| p.borrow_mut().take());
    let report = report(&message, place, &path(), &crate::shell::palette::add_project::iso_now());
    CRASH.with(|c| *c.borrow_mut() = Some(Crash { message, report, copied_at: None }));
    None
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
        .child(kit::Button::new("Reload app").variant("outline").size("sm").on_press(reload).build(t))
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

/// "Reload app": Rune has no page to reload, so it leaves for a fresh thread draft, as a
/// reload clears what the crashed view was showing, and draws again.
fn reload(s: &mut App) {
    retry();
    s.navigate(Route::Home { project_id: None });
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
}
