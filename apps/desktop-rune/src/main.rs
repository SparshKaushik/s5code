//! S5 Code's desktop client, native on Rune. It speaks to the same server the Electron app does
//! (`s5_net`) and reproduces the web client's UI (apps/web) surface by surface.
//!
//! Each surface module owns its slice of UI state (`App::ui.*`) and its headless scenes, which
//! render recorded server state from `fixtures/` for pixel comparison against the web app.

mod add_to_machine;
mod chat;
mod cloud;
mod crash;
mod data;
mod desktop;
mod env;
mod host;
mod icons;
mod keep_alive;
mod kit;
mod links;
mod not_found;
mod notify;
mod onboarding;
mod pages;
mod panel;
mod search;
mod settings;
mod speech;
mod workspaces;
mod shell;
mod theme;
mod tokens;
mod wizard;

/// The entry the desktop shell hands `t3code://new?…` prompt links to: `prompt_link::open(app, url)`.
pub(crate) use links as prompt_link;

/// The Linux launcher entry (`<APP_ID>.desktop`) the unread badge counts on.
pub use desktop::APP_ID;

use rune::{App as RuneApp, AppSpec, Cx, El, KeyEvent, Tx, Waker};

use crate::data::Source;
use crate::theme::T;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Appearance {
    System,
    Light,
    Dark,
}

/// The web client's routes: `/` (new thread draft), `/$environmentId/$threadId`, `/settings/*`,
/// `/pull-requests`, `/workflows`, `/issues` and `/usage`.
#[derive(Clone, PartialEq, Debug)]
pub enum Route {
    Home { project_id: Option<String> },
    Thread(String),
    LinkedThread(chat::linked::Target),
    Settings(String),
    PullRequests,
    Workflows(pages::workflows::Location),
    Issues,
    Usage,
}

impl Route {
    /// Settings and usage are route modals: the frame keeps the route they opened over.
    fn is_modal(&self) -> bool {
        matches!(self, Route::Settings(_) | Route::Usage)
    }
}

/// Per-surface UI state; each module owns its struct.
#[derive(Default)]
pub struct Ui {
    pub add_to_machine: add_to_machine::Ui,
    pub cloud: cloud::Ui,
    pub shell: shell::Ui,
    pub chat: chat::Ui,
    pub panel: panel::Ui,
    pub settings: settings::Ui,
    pub workspaces: workspaces::Ui,
    pub pages: pages::Ui,
    pub notify: notify::Ui,
    pub search: search::Ui,
    pub onboarding: onboarding::Ui,
    pub desktop: desktop::Ui,
    pub env: env::Ui,
    pub links: links::Ui,
    pub wizard: wizard::Ui,
    pub keep_alive: keep_alive::Ui,
}

pub struct App {
    pub src: Source,
    pub appearance: Appearance,
    pub client_settings: settings::client::ClientSettings,
    pub route: Route,
    /// Wall clock for relative times; scenes pin it so snapshots are stable.
    pub now_ms: i64,
    pub ui: Ui,
    /// Server lifecycle from `host`: the bundled server becoming ready, or failing for good.
    host: Option<std::sync::mpsc::Receiver<host::Event>>,
}

impl App {
    fn new() -> App {
        let src = Source::Fixture(if host::live() { data::empty_state() } else { data::fixture_state() });
        let client_settings = settings::client::ClientSettings::load();
        let appearance = settings::appearance(&client_settings);
        App { src, appearance, client_settings, route: Route::Home { project_id: None }, now_ms: data::now_ms(), ui: Ui::default(), host: None }
    }

    pub fn state(&self) -> &s5_net::State {
        self.src.state()
    }

    /// The route the window frame shows: under a route modal, the one it opened from.
    pub fn frame_route(&self) -> &Route {
        match (&self.route, &self.ui.settings.return_route) {
            (Route::Settings(_) | Route::Usage, Some(back)) => back,
            (route, _) => route,
        }
    }

    pub fn navigate(&mut self, route: Route) {
        self.navigate_in(route, None);
    }

    pub(crate) fn navigate_in(&mut self, route: Route, environment: Option<&str>) {
        let changed = route != self.route || environment.is_some_and(|key| key != self.ui.env.active);
        if route.is_modal() && !self.route.is_modal() {
            self.ui.settings.return_route = Some(self.route.clone());
        }
        if matches!(route, Route::Home { .. } | Route::Thread(_) | Route::LinkedThread(_)) {
            self.ui.pages.main_route = Some(route.clone());
        }
        if changed {
            chat::linked::route_changed(self);
            panel::flush_file(self);
        }
        if let Some(key) = environment {
            env::switch(self, key);
        } else {
            env::follow(self, &route);
        }
        if let Route::Thread(id) = &route
            && let Some(net) = self.src.net()
        {
            net.watch_thread(id);
        }
        if matches!(route, Route::Home { .. } | Route::Thread(_)) && changed {
            chat::composer::focus(self, &route);
        }
        self.route = route;
    }
}

fn setup(s: &mut App, waker: Waker) {
    s.ui.panel.waker = Some(waker.clone());
    cloud::start(s);
    env::start(s);
    prompt_link::start(s);
    s.host = host::start(move || waker());
}

fn poll_host(s: &mut App) -> bool {
    let Some(event) = s.host.as_ref().and_then(|rx| rx.try_recv().ok()) else { return false };
    match event {
        host::Event::Ready { url, token } => {
            #[cfg(windows)]
            if host::wsl_only() { return true; }
            let waker = s.ui.panel.waker.clone().expect("setup stores the waker");
            s.ui.desktop.server = Some((url.clone(), token.clone()));
            s.ui.desktop.startup_failure = None;
            s.ui.desktop.local_off = false;
            *env::local_mut(s) = Source::Live(s5_net::Net::connect(&url, &token, move || waker()));
            if s.ui.env.active == env::LOCAL {
                s.navigate(s.route.clone());
            }
        }
        #[cfg(windows)]
        host::Event::WslReady { generation, distro, instance_id, url, token, only } => {
            if desktop::wsl::runtime::current(generation) {
                s.ui.desktop.wsl_error = None;
                env::register_wsl(s, instance_id, &distro, &url, &token);
                s.ui.desktop.wsl_only_pending = only.then_some(generation);
                if !only { host::set_wsl_only(false); }
            }
        }
        #[cfg(windows)]
        host::Event::WslOffline { generation, error, fatal } => {
            if desktop::wsl::runtime::current(generation) {
                // Electron's boxes when WSL-only falls back to Windows: for good, or while WSL retries.
                if let Some(reason) = error.as_deref().filter(|_| host::wsl_only() || desktop::wsl::saved().only) {
                    if fatal {
                        match desktop::wsl::save_windows_fallback() {
                            Ok(settings) => s.ui.settings.connections.wsl.settings = settings,
                            Err(error) => eprintln!("s5code-rune: couldn't save the Windows fallback: {error}"),
                        }
                        let body = format!("{reason}\n\nFalling back to the Windows backend so S5 Code can open. Re-enable the WSL backend from Settings > Sharing & access once the WSL distro is fixed.");
                        shell::palette::toast_error(s, "WSL backend couldn't start", Some(&body));
                    } else if s.ui.desktop.wsl_error.is_none() {
                        let body = format!("{reason}\n\nS5 Code is using the Windows backend for now.");
                        shell::palette::toast_error(s, "WSL backend is still unavailable", Some(&body));
                    }
                }
                s.ui.desktop.wsl_error = error;
                s.ui.desktop.wsl_only_pending = None;
                env::unregister_wsl(s);
                host::set_wsl_only(false);
            }
        }
        // Electron keeps the first failure's details while later attempts retry.
        host::Event::Failing(failure) => {
            s.ui.desktop.startup_failure.get_or_insert(failure);
        }
        // Web's `readPrimaryEnvironmentTarget` is null: an empty, settled local environment, so
        // remote environments still merge in and the window never waits for a server.
        host::Event::Off => {
            s.ui.desktop.server = None;
            s.ui.desktop.startup_failure = None;
            s.ui.desktop.local_off = true;
            let mut state = data::empty_state();
            state.conn = s5_net::Conn::Closed(host::LOCAL_OFF.into());
            state.shell_ready = true;
            *env::local_mut(s) = Source::Fixture(state);
            #[cfg(windows)]
            if host::wsl_only() && s.ui.env.active == env::LOCAL {
                s.navigate(Route::Home { project_id: None });
            }
        }
        host::Event::Failed(reason) => {
            eprintln!("s5code-rune: {reason}");
            if let Source::Fixture(state) = env::local_mut(s) {
                state.conn = s5_net::Conn::Closed(reason);
            }
        }
    }
    true
}

fn poll(s: &mut App, t: f64, tx: &mut Tx) -> bool {
    crash::shield(s, |s| poll_all(s, t, tx)).unwrap_or(true)
}

fn poll_all(s: &mut App, _: f64, tx: &mut Tx) -> bool {
    let mut changed = poll_host(s);
    changed |= env::drain(s);
    changed |= chat::linked::poll(s);
    #[cfg(windows)]
    if let Some(generation) = s.ui.desktop.wsl_only_pending {
        if !desktop::wsl::runtime::current(generation) {
            s.ui.desktop.wsl_only_pending = None;
        } else if env::wsl_connected(s) {
            s.ui.desktop.wsl_only_pending = None;
            host::set_wsl_only(true);
        }
    }
    // Before the server update reads the lifecycle events it buffers.
    changed |= shell::lifecycle::poll(s);
    changed |= workspaces::poll(s);
    changed |= panel::poll(s, tx);
    changed |= settings::poll(s);
    changed |= settings::connect_devices::poll(s);
    changed |= settings::browser_profiles::poll(s, tx);
    changed |= settings::pulse_tick(s, tx);
    settings::fonts::follow(s, tx);
    changed |= chat::timeline::poll(s, tx);
    changed |= chat::composer::poll(s);
    changed |= chat::side::poll(s);
    changed |= chat::remember_route(s);
    changed |= shell::palette::poll(s);
    changed |= shell::sidebar::poll(s);
    changed |= shell::swipe::poll(s);
    changed |= pages::poll(s);
    changed |= pages::pr_code::answer_reveal(s, tx);
    changed |= pages::pr_detail::anchor_header(s, tx);
    changed |= shell::quit::poll(s);
    changed |= chat::details::poll(s);
    changed |= notify::poll(s);
    changed |= shell::slow_requests::poll(s, tx);
    changed |= shell::notices::poll(s);
    changed |= shell::announcer::poll(s);
    shell::title::poll(s, tx);
    changed |= shell::star::poll(s, tx);
    changed |= shell::confetti::poll(s, tx);
    changed |= shell::sidebar::everything::poll(s, tx);
    changed |= shell::toast::poll(s, tx);
    changed |= onboarding::poll(s, tx);
    changed |= env::poll(s);
    changed |= links::poll(s);
    changed |= cloud::poll(s);
    changed |= add_to_machine::poll(s);
    keep_alive::poll(s);
    changed |= settings::codex_callback::poll(s);
    changed |= wizard::poll(s);
    changed |= search::poll(s);
    changed |= desktop::poll(s, tx);
    changed |= desktop::capture::poll(s, tx);
    chat::details::watch(s);
    let now = data::now_ms();
    if matches!(s.src, Source::Live(_)) && now / 1000 != s.now_ms / 1000 {
        s.now_ms = now;
        changed = true;
    }
    tx.wake_after(std::time::Duration::from_millis(1000));
    changed
}

fn on_key(s: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    crash::shield(s, |s| keys(s, e, tx)).unwrap_or(true)
}

/// The window is going: what waits on a throttle is written now.
fn on_close(s: &mut App, _: &mut Tx) {
    crash::shield(s, panel::flush_layouts);
}

fn on_wheel(s: &mut App, wheel: &rune::WheelWatch, tx: &mut Tx) {
    crash::shield(s, |s| shell::swipe::on_wheel(s, wheel, tx));
}

fn keys(s: &mut App, e: &KeyEvent, tx: &mut Tx) -> bool {
    if desktop::menu_key(s, e, tx) {
        return true;
    }
    panel::note_key(e, tx);
    // Lone modifiers only drive the pull request rows' Shift actions; the other handlers predate
    // them (the sidebar would hand mod+z back to text fields on the Cmd press alone).
    if matches!(e.key, rune::Key::Modifier { .. }) {
        return shell::sidebar::on_modifier(s, e, tx) | settings::snapshots::on_modifier(s, e) || pages::on_modifier(s, e);
    }
    panel::preview::note_focus(s, tx);
    desktop::developer_tools_key(s, e, tx)
        || shell::quit::on_key(s, e, tx)
        || search::on_key(s, e, tx)
        || settings::on_key(s, e, tx)
        || pages::on_key(s, e, tx)
        || shell::on_key(s, e, tx)
        || chat::on_key(s, e, tx)
        || desktop::on_key(s, e, tx)
}

pub fn is_dark(s: &App, cx: &Cx<App>) -> bool {
    match s.appearance {
        Appearance::System => cx.system_dark(),
        Appearance::Light => false,
        Appearance::Dark => true,
    }
}

fn view(s: &App, cx: &mut Cx<App>) -> El {
    let t: T = settings::apply_theme(s, theme::theme(is_dark(s, cx)));
    let app = crash::guard(s, cx, &t, |cx| shell::view(s, cx, &t));
    crash::frame(s, cx, &t, |cx| desktop::frame(s, cx, app, &t))
}

/// Every module's scenes, gathered once.
fn scenes() -> &'static [(&'static str, fn(&mut App))] {
    let all: Vec<(&'static str, fn(&mut App))> =
        [shell::SCENES, shell::palette::SCENES, shell::sidebar::SCENES, chat::timeline::SCENES, chat::linked::SCENES, chat::composer::SCENES, panel::SCENES, panel::FILE_VIEWER_SCENES, settings::SCENES, settings::snapshots::SCENES, pages::SCENES, kit::SCENES, env::SCENES, add_to_machine::SCENES, links::SCENES, not_found::SCENES, desktop::SCENES, desktop::updates::SCENES, crash::SCENES].concat();
    Box::leak(all.into_boxed_slice())
}

/// Pins the clock for scenes where the references were captured: 28 minutes after the newest
/// thread update in the fixtures ("Replay showcase" reads 29m).
pub fn scene_clock(s: &mut App) {
    let newest = s.state().threads.iter().filter_map(|t| data::ts(t, "updatedAt")).max().unwrap_or(0);
    s.now_ms = newest + 28 * 60_000;
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--check-server") {
        std::process::exit(host::check());
    }
    if let [_, flag, manifest, archive] = std::env::args().collect::<Vec<_>>().as_slice()
        && flag == "--check-update-archive"
    {
        std::process::exit(desktop::updates::check_archive(manifest.as_ref(), archive.as_ref()));
    }
    // A second launch focuses the running window and exits.
    let Some(instance) = desktop::single::claim() else { return };
    // Compiles the Metal pipelines on a thread while the app starts, not on the first frames.
    rune::prewarm_gpu();
    crash::install();
    // Electron's `webPreferences.spellcheck` defaults on; fields that web marks spellCheck={false} opt out.
    rune::spell::set_default(true);
    let (fonts, families) = settings::fonts::launch();
    let spec = AppSpec {
        min_size: Some(desktop::MIN_SIZE),
        fonts,
        families,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: scenes(),
        ..AppSpec::new("S5 Code", desktop::initial_size(), App::new, view)
    };
    let mut app = desktop::configure(RuneApp::new(spec).modifier_keys().on_wheel(on_wheel).on_close(on_close).prewarm_effects(rune::PrewarmEffects::BACKDROP_BLUR)).on_open_url(links::on_open_url).compositor(panel::DeviceViewport::default());
    panel::popout::register(&mut app);
    desktop::capture::register(&mut app);
    desktop::permission_helper::register(&mut app);
    notify::set_window(app.handle());
    instance.serve(app.handle());
    #[cfg(unix)]
    desktop::activation::serve(app.handle());
    #[cfg(target_os = "macos")]
    desktop::macos::handle_open_documents(app.handle());
    #[cfg(unix)]
    desktop::signals::install(app.handle());
    // A handler's panic ends the event loop; the app relaunches on its crash screen.
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || app.run())).err().map(crash::ended);
    notify::shutdown();
    panel::browser::shutdown();
    host::shutdown();
    env::ssh::shutdown();
    drop(instance);
    crash::relaunch(ended);
}
