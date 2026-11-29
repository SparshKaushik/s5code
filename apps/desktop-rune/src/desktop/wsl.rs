use serde_json::{Map, Value, json};

mod release;
#[cfg(windows)]
pub(crate) mod runtime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Distro {
    pub name: String,
    pub is_default: bool,
    pub version: u8,
}

fn valid_distro(name: &str) -> bool {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = name.as_bytes();
    bytes.first().is_some_and(|b| word(*b))
        && bytes.last().is_some_and(|b| word(*b))
        && bytes.iter().all(|b| word(*b) || matches!(b, b' ' | b'-' | b'.'))
}

fn decode_output(bytes: &[u8]) -> String {
    let bom = bytes.starts_with(&[0xff, 0xfe]);
    let looks_utf16 = bytes.iter().take(80).skip(1).step_by(2).filter(|&&b| b == 0).count() > 10;
    if bom || looks_utf16 {
        let words: Vec<u16> = bytes[if bom { 2 } else { 0 }..].chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        String::from_utf16_lossy(&words)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn parse_distros(bytes: &[u8]) -> Vec<Distro> {
    decode_output(bytes).lines().filter(|line| !line.trim().is_empty()).skip(1)
        .filter_map(|line| {
            let line = line.trim();
            let is_default = line.starts_with('*');
            let line = line.strip_prefix('*').unwrap_or(line).trim();
            let columns: Vec<_> = line.split("  ").map(str::trim).filter(|field| !field.is_empty()).collect();
            let [name, _, version] = columns.as_slice() else { return None };
            let version = version.parse().ok().filter(|v| matches!(v, 1 | 2))?;
            valid_distro(name).then(|| Distro { name: (*name).to_owned(), is_default, version })
        }).collect()
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub distro: Option<String>,
    pub only: bool,
}

impl Settings {
    pub fn from_document(doc: &Map<String, Value>) -> Self {
        Self {
            enabled: doc.get("wslBackendEnabled").and_then(Value::as_bool)
                .unwrap_or_else(|| doc.get("wslMode").and_then(Value::as_str) == Some("wsl")),
            distro: doc.get("wslDistro").and_then(Value::as_str).filter(|name| valid_distro(name)).map(str::to_owned),
            only: doc.get("wslOnly").and_then(Value::as_bool) == Some(true),
        }
    }

    fn write_to(&self, doc: &mut Map<String, Value>) {
        doc.remove("wslMode");
        doc.insert("wslBackendEnabled".into(), json!(self.enabled));
        doc.insert("wslDistro".into(), json!(self.distro));
        doc.insert("wslOnly".into(), json!(self.only));
    }

    /// Electron's `applyWslWindowsFallback`: WSL off and WSL-only cleared, so re-enabling WSL
    /// can't bring back the mode that failed; the distro stays chosen.
    pub fn windows_fallback(&self) -> Self {
        Self { enabled: false, distro: self.distro.clone(), only: false }
    }

    pub fn effective_distro<'a>(&'a self, distros: &'a [Distro]) -> Option<&'a str> {
        self.distro.as_deref().or_else(|| distros.iter().find(|d| d.is_default).map(|d| d.name.as_str()))
    }
}

pub fn unc_to_linux(path: &str) -> Option<(&str, String)> {
    let mut parts = path.trim().strip_prefix(r"\\")?.split('\\');
    let host = parts.next()?;
    if !host.eq_ignore_ascii_case("wsl.localhost") && !host.eq_ignore_ascii_case("wsl$") {
        return None;
    }
    let distro = parts.next().filter(|name| valid_distro(name))?;
    Some((distro, format!("/{}", parts.filter(|part| !part.is_empty()).collect::<Vec<_>>().join("/"))))
}

/// A Windows drive path under the distro's automount `root`, as `wslpath -u` (Electron's
/// `windowsToWslPath`) maps it.
pub fn drive_to_linux(path: &str, root: &str) -> Option<String> {
    let [drive, b':', b'\\' | b'/', ..] = path.as_bytes() else { return None };
    if !drive.is_ascii_alphabetic() { return None; }
    let drive = drive.to_ascii_lowercase() as char;
    let rest = path[3..].replace('\\', "/");
    Some(if rest.is_empty() { format!("{root}{drive}") } else { format!("{root}{drive}/{rest}") })
}

/// `[automount] root` from a distro's `/etc/wsl.conf`, ending in `/`: `/mnt/` unless set to an
/// absolute path.
pub fn automount_root(conf: &str) -> String {
    let mut section = "";
    let mut root = None;
    for line in conf.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim();
        } else if section.eq_ignore_ascii_case("automount")
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("root")
        {
            root = Some(value.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_owned());
        }
    }
    let root = root.filter(|r| r.starts_with('/')).unwrap_or_else(|| "/mnt/".into());
    if root.ends_with('/') { root } else { format!("{root}/") }
}

/// Electron's `resolveWslPickFolderDefaultPath`: where the folder dialog opens for a WSL project,
/// with `~` as the distro user's `home` and `/home` when it is unknown.
pub fn pick_folder_default(distro: &str, initial: &str, home: Option<&str>) -> Option<String> {
    let initial = initial.trim();
    if initial.starts_with(r"\\") { return Some(initial.to_owned()); }
    let home = home.filter(|home| home.starts_with('/')).unwrap_or("/home");
    let linux = match initial.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) if rest.starts_with('/') => format!("{}{rest}", home.trim_end_matches('/')),
        _ if initial.starts_with('/') => initial.to_owned(),
        _ => "/home".to_owned(),
    };
    linux_to_unc(distro, &linux)
}

fn read_document(path: &std::path::Path) -> Result<Map<String, Value>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => match crate::settings::client::lenient_json(&text) {
            Some(Value::Object(doc)) => Ok(doc),
            _ => Err("Could not read desktop settings.".into()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error.to_string()),
    }
}

/// Saves the Windows fallback into the desktop settings at `path`, keeping every other key.
pub fn save_windows_fallback_at(path: &std::path::Path) -> Result<Settings, String> {
    let mut doc = read_document(path)?;
    let fallback = Settings::from_document(&doc).windows_fallback();
    fallback.write_to(&mut doc);
    crate::settings::client::write(path, &doc).map_err(|error| error.to_string())?;
    Ok(fallback)
}

/// The WSL settings as saved.
#[cfg(windows)]
pub fn saved() -> Settings {
    windows::document().map(|doc| Settings::from_document(&doc)).unwrap_or_default()
}

/// After a fatal WSL-only failure, as Electron's backend pool does.
#[cfg(windows)]
pub fn save_windows_fallback() -> Result<Settings, String> {
    save_windows_fallback_at(&windows::settings_path())
}

/// The distro's automount root, read through its UNC share while it runs.
#[cfg(windows)]
pub fn distro_automount_root(distro: &str) -> String {
    let conf = valid_distro(distro).then(|| std::fs::read_to_string(format!(r"\\wsl.localhost\{distro}\etc\wsl.conf")).ok()).flatten();
    automount_root(conf.as_deref().unwrap_or_default())
}

pub fn linux_to_unc(distro: &str, path: &str) -> Option<String> {
    if !valid_distro(distro) || !path.starts_with('/') { return None; }
    Some(format!(r"\\wsl.localhost\{distro}{}", path.replace('/', "\\")))
}

pub fn instance_id(distro: Option<&str>) -> Option<String> {
    match distro {
        Some(distro) => valid_distro(distro).then(|| format!("wsl:{distro}")),
        None => Some("wsl:default".into()),
    }
}

#[derive(Default)]
pub struct Ui {
    pub settings: Settings,
    pub distros: Option<Vec<Distro>>,
    pub error: Option<String>,
    pub available: bool,
    loading: bool,
    pub open: bool,
    pub confirm: Option<Settings>,
    scene: bool,
    #[cfg(windows)]
    pending: Option<std::sync::mpsc::Receiver<Result<Vec<Distro>, String>>>,
}

#[cfg(not(windows))]
impl Ui {
    fn load(&mut self, _: Option<crate::Waker>) {}
    fn save(&mut self, settings: Settings) {
        if self.scene { self.settings = settings; }
    }
}

pub fn visible(s: &crate::App) -> bool {
    if s.ui.settings.connections.wsl.scene && rune::is_headless() { return true; }
    #[cfg(windows)]
    return crate::host::wsl_managed() && (crate::settings::permissions::can_on(s, crate::env::LOCAL, "environment:maintain")
        || (s.ui.settings.connections.wsl.settings.enabled && crate::env::wsl_maintainable(s)));
    #[cfg(not(windows))]
    false
}

fn running(s: &crate::App) -> bool {
    if s.ui.settings.connections.wsl.scene { return s.ui.settings.connections.wsl.settings.enabled; }
    #[cfg(windows)]
    return crate::env::wsl_running(s);
    #[cfg(not(windows))]
    false
}

pub fn scene(s: &mut crate::App, confirm: bool) {
    s.ui.settings.connections.wsl = Ui {
        scene: true,
        available: true,
        distros: Some(vec![
            Distro { name: "Ubuntu".into(), is_default: true, version: 2 },
            Distro { name: "Debian".into(), is_default: false, version: 2 },
        ]),
        settings: Settings { enabled: !confirm, ..Settings::default() },
        confirm: confirm.then(|| Settings { enabled: true, distro: Some("Ubuntu".into()), only: false }),
        ..Ui::default()
    };
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use std::sync::mpsc::{self, TryRecvError};

    pub(super) fn settings_path() -> PathBuf {
        crate::host::t3_home().join("userdata").join("desktop-settings.json")
    }

    pub(super) fn document() -> Result<Map<String, Value>, String> {
        read_document(&settings_path())
    }

    pub(super) fn list_distros() -> Result<Vec<Distro>, String> {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let mut child = match Command::new("wsl.exe").args(["-l", "-v"])
            .creation_flags(CREATE_NO_WINDOW).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
        {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        let mut stdout = child.stdout.take().expect("piped WSL output");
        let read = std::thread::spawn(move || {
            let mut output = Vec::new();
            stdout.read_to_end(&mut output)?;
            Ok::<_, io::Error>(output)
        });
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => {
                    let bytes = read.join().map_err(|_| "Couldn't read the WSL distro list.")?
                        .map_err(|error| error.to_string())?;
                    return Ok(parse_distros(&bytes));
                }
                Ok(Some(_)) => return Ok(Vec::new()),
                Ok(None) if start.elapsed() < Duration::from_secs(10) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(result.err().map_or_else(|| "wsl.exe --list --verbose timed out".into(), |error| error.to_string()));
                }
            }
        }
    }

    impl Ui {
        pub fn probe(&mut self, wake: Option<crate::Waker>) {
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            self.loading = true;
            std::thread::spawn(move || {
                let _ = tx.send(list_distros());
                if let Some(wake) = wake { wake(); }
            });
        }

        pub fn load(&mut self, wake: Option<crate::Waker>) {
            match document() {
                Ok(doc) => self.settings = Settings::from_document(&doc),
                Err(error) => { self.error = Some(error); return; }
            }
            self.available = matches!(crate::desktop::policy::current(), crate::desktop::policy::Policy::None)
                && std::env::var_os("SystemRoot").map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32/wsl.exe").is_file();
            if self.available { self.probe(wake); } else { self.distros = Some(Vec::new()); }
        }

        pub fn poll(&mut self) -> bool {
            let Some(pending) = &self.pending else { return false };
            match pending.try_recv() {
                Ok(Ok(distros)) => { self.distros = Some(distros); self.error = None; }
                Ok(Err(error)) => self.error = Some(error),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => self.error = Some("Couldn't load the WSL backend state.".into()),
            }
            self.pending = None;
            self.loading = false;
            true
        }

        pub fn save(&mut self, settings: Settings) {
            if self.scene {
                self.settings = settings;
                return;
            }
            let result = document().and_then(|mut doc| {
                settings.write_to(&mut doc);
                crate::settings::client::write(&settings_path(), &doc).map_err(|error| error.to_string())
            });
            match result {
                Ok(()) => {
                    self.settings = settings;
                    self.error = None;
                    crate::host::apply_wsl_setting();
                }
                Err(error) => self.error = Some(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_utf8_and_utf16_without_reading_localized_status() {
        let list = "  NAME     STATE        VERSION\r\n* Ubuntu  Ausgeführt   2\r\n  Dev Distro  Stopped   1\r\n  Invalid   Stopped   9\r\n";
        let utf16: Vec<u8> = list.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let expected = [
            Distro { name: "Ubuntu".into(), is_default: true, version: 2 },
            Distro { name: "Dev Distro".into(), is_default: false, version: 1 },
        ];
        assert_eq!(parse_distros(list.as_bytes()), expected);
        assert_eq!(parse_distros(&utf16), expected);
        assert_eq!(parse_distros(&[&[0xff, 0xfe], utf16.as_slice()].concat()), expected);
    }

    #[test]
    fn legacy_mode_yields_to_explicit_preferences() {
        let mut doc = json!({"wslMode":"wsl","wslDistro":"Dev Distro","wslOnly":true,"other":42}).as_object().unwrap().clone();
        assert!(Settings::from_document(&doc).enabled);
        let off = Settings { distro: Some("Dev Distro".into()), ..Settings::default() };
        off.write_to(&mut doc);
        assert_eq!(Settings::from_document(&doc), off);
        assert_eq!(doc["other"], 42);
        assert!(!doc.contains_key("wslMode"));
        assert_eq!(Settings::default().effective_distro(&parse_distros(b"NAME  STATE  VERSION\n* Ubuntu  Running  2")), Some("Ubuntu"));
    }

    #[test]
    fn drives_mount_under_the_distros_automount_root() {
        assert_eq!(automount_root(""), "/mnt/");
        assert_eq!(automount_root("[automount]\nenabled = true\n"), "/mnt/");
        assert_eq!(automount_root("[boot]\nsystemd=true\n\n[AutoMount]\nroot = /windir\n"), "/windir/");
        assert_eq!(automount_root("[automount]\nroot=\"/\"  # drives at the top\n"), "/");
        assert_eq!(automount_root("[network]\nroot = /elsewhere/\n[automount]\n# root = /commented/\n"), "/mnt/", "only the automount section's own key");
        assert_eq!(automount_root("[automount]\nroot = relative\n"), "/mnt/", "wslpath needs an absolute root");
        assert_eq!(drive_to_linux(r"E:\src\app", &automount_root("[automount]\nroot = /windir/")), Some("/windir/e/src/app".into()));
    }

    #[test]
    fn translates_absolute_paths_in_their_owning_distro() {
        assert_eq!(unc_to_linux(r"\\WSL$\Dev Distro\home\me"), Some(("Dev Distro", "/home/me".into())));
        assert_eq!(unc_to_linux(r"\\wsl.localhost\Ubuntu"), Some(("Ubuntu", "/".into())));
        assert_eq!(unc_to_linux(r"\\example\Ubuntu\home"), None);
        assert_eq!(unc_to_linux(r"\\wsl$\..\home"), None);
        assert_eq!(drive_to_linux(r"C:\Users\me", "/mnt/"), Some("/mnt/c/Users/me".into()));
        assert_eq!(drive_to_linux(r"D:\", "/"), Some("/d".into()));
        assert_eq!(drive_to_linux(r"C:relative", "/mnt/"), None);
        assert_eq!(linux_to_unc("Ubuntu", "/tmp/a"), Some(r"\\wsl.localhost\Ubuntu\tmp\a".into()));
        assert_eq!(instance_id(Some("Dev Distro")).as_deref(), Some("wsl:Dev Distro"));
        assert!(instance_id(Some("../Ubuntu")).is_none());
        assert_eq!(instance_id(None).as_deref(), Some("wsl:default"));
    }

    #[test]
    fn pick_folder_defaults_expand_the_distro_users_home() {
        let home = Some("/home/me");
        let open = |initial, home| pick_folder_default("Ubuntu", initial, home);
        assert_eq!(open("~", home).as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\me"));
        assert_eq!(open("~/src/app", home).as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\me\src\app"));
        assert_eq!(open("~/src", Some("/")).as_deref(), Some(r"\\wsl.localhost\Ubuntu\src"));
        assert_eq!(open("~", None).as_deref(), Some(r"\\wsl.localhost\Ubuntu\home"), "an unknown home opens /home");
        assert_eq!(open("~/src", None).as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\src"));
        assert_eq!(open("~other/src", home).as_deref(), Some(r"\\wsl.localhost\Ubuntu\home"), "another user's home is not expanded");
        assert_eq!(open("/srv/app", home).as_deref(), Some(r"\\wsl.localhost\Ubuntu\srv\app"));
        assert_eq!(open("", home).as_deref(), Some(r"\\wsl.localhost\Ubuntu\home"));
        assert_eq!(open(r"\\wsl$\Debian\srv", home).as_deref(), Some(r"\\wsl$\Debian\srv"));
    }

    #[test]
    fn a_fatal_wsl_only_failure_saves_the_windows_fallback_until_wsl_is_chosen_again() {
        let path = std::env::temp_dir().join(format!("s5code-wsl-fallback-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"wslMode":"wsl","wslDistro":"Dev Distro","wslOnly":true,"other":42}"#).unwrap();
        let saved = save_windows_fallback_at(&path);
        let doc = read_document(&path);
        let _ = std::fs::remove_file(&path);
        let mut doc = doc.unwrap();
        let fallback = Settings { enabled: false, distro: Some("Dev Distro".into()), only: false };
        assert_eq!(saved, Ok(fallback.clone()));
        assert_eq!(Settings::from_document(&doc), fallback, "the next launch starts on Windows");
        assert_eq!(doc["other"], 42);
        // The way back: choosing the distro in Settings saves WSL on, without the WSL-only mode that failed.
        Settings { enabled: true, ..fallback }.write_to(&mut doc);
        assert_eq!(Settings::from_document(&doc), Settings { enabled: true, distro: Some("Dev Distro".into()), only: false });
    }
}

pub(crate) mod controls {
    use super::Settings;
    use crate::{App, kit, theme::{self, AlphaMul, T}};
    use rune::{El, col, row, text};

    const OFF: &str = "backend:wsl-off";
    const DEFAULT: &str = "backend:default-wsl";

    pub fn rows(s: &App, t: &T, layers: &mut Vec<El>) -> Vec<El> {
        let state = &s.ui.settings.connections.wsl;
        let setting = &state.settings;
        let startup_error = s.ui.desktop.wsl_error.as_ref().map(|error| format!("WSL backend couldn't start: {error}"));
        let Some(distros) = &state.distros else {
            return state.error.as_ref().map(|error| {
                let retry = kit::Button::new(if state.loading { "Retrying…" } else { "Retry" }).variant("outline").size("sm").disabled(state.loading).on_press(|s: &mut App| {
                    s.ui.settings.connections.wsl.load(s.ui.panel.waker.clone());
                }).build(t);
                setting_row(t, "WSL backend", "Couldn't load the WSL backend state.", Some(error), retry)
            }).into_iter().collect();
        };
        if !state.available {
            if !setting.enabled && !setting.only { return Vec::new(); }
            let off = kit::Button::new("Switch to Windows").variant("outline").size("sm").on_press(|s: &mut App| {
                let state = &mut s.ui.settings.connections.wsl;
                let next = Settings { distro: state.settings.distro.clone(), ..Settings::default() };
                if state.settings.only {
                    state.confirm = Some(next);
                } else {
                    state.save(next);
                }
            }).build(t);
            return vec![setting_row(t, "WSL backend", "WSL is unavailable, so Windows is running instead. Turn WSL off to clear this preference.", startup_error.as_deref(), off)];
        }

        let current = if setting.enabled { setting.effective_distro(distros).unwrap_or(DEFAULT) } else { OFF };
        let mut options = vec![OFF.to_owned()];
        options.extend(distros.iter().map(|d| d.name.clone()));
        if distros.is_empty() {
            options.push(DEFAULT.into());
        }
        if setting.enabled && !options.iter().any(|option| option == current) {
            options.push(current.to_owned());
        }
        let mut select = kit::Select::new("wsl-backend", &options)
            .label("WSL backend").width(224.0).size("sm").hide_indicator().current(Some(current))
            .display(match current { OFF => "Off", DEFAULT => "Default distro", distro => distro })
            .option_name(OFF, "Off").option_name(DEFAULT, "Default distro")
            .open(state.open)
            .on_toggle(|s: &mut App| s.ui.settings.connections.wsl.open ^= true)
            .on_close(|s: &mut App| s.ui.settings.connections.wsl.open = false)
            .on_choose(|s: &mut App, value: &str, _: &mut rune::Tx| {
                let running = super::running(s);
                let state = &mut s.ui.settings.connections.wsl;
                state.open = false;
                let next = if value == OFF {
                    Settings { distro: state.settings.distro.clone(), ..Settings::default() }
                } else {
                    Settings { enabled: true, distro: (value != DEFAULT).then(|| value.to_owned()), only: state.settings.only }
                };
                let distros = state.distros.as_deref().unwrap_or_default();
                if next == state.settings || (next.enabled && state.settings.enabled
                    && next.effective_distro(distros) == state.settings.effective_distro(distros))
                {
                    return;
                }
                if !state.settings.enabled || state.settings.only || running {
                    state.confirm = Some(next);
                } else {
                    state.save(next);
                }
            });
        for distro in distros.iter().filter(|d| d.is_default) {
            select = select.option_name(&distro.name, format!("{} (default)", distro.name));
        }
        let control = select.build(&kit::theme(t), layers);
        let status = state.error.as_deref().or(startup_error.as_deref());
        let mut rows = vec![setting_row(t, "WSL backend", "Run the selected WSL distro alongside Windows. Projects remain on their current filesystem.", status, control)];
        if setting.enabled {
            let switch = kit::Switch::new(setting.only).label("Run WSL only").hide_label().on_toggle(|s: &mut App| {
                let state = &mut s.ui.settings.connections.wsl;
                let mut next = state.settings.clone();
                next.only = !next.only;
                state.confirm = Some(next);
            }).build(&kit::theme(t));
            rows.push(setting_row(t, "WSL only", "Run only the WSL backend. T3 Code restarts when this changes.", None, switch).pl(32.0).fill(t.c.muted.alpha_mul(0.2)));
        }
        rows
    }

    pub fn confirm(s: &App, t: &T, layers: &mut Vec<El>) {
        let state = &s.ui.settings.connections.wsl;
        let Some(next) = &state.confirm else { return };
        let previous = &state.settings;
        let close = |s: &mut App| s.ui.settings.connections.wsl.confirm = None;
        let enabling = next.enabled && !previous.enabled;
        let (title, description, action) = if enabling {
            ("Start the WSL backend", "Run the WSL backend alongside the Windows one, or stop the Windows backend and use only WSL? You can change this later from Settings.", "Run both backends")
        } else if !next.enabled && previous.only {
            ("Turn off WSL and switch back to Windows?", "T3 Code will restart on the Windows backend. Threads and projects opened against WSL stay safe inside the distro and become available again when you re-enable WSL.", "Switch to Windows")
        } else if !next.enabled {
            ("Disable WSL backend?", "The WSL backend will stop. Threads and projects opened against WSL stay safe inside the distro, but they'll be unavailable in T3 Code until you re-enable WSL.", "Disable WSL")
        } else if next.distro != previous.distro {
            ("Switch WSL distro?", "T3 Code will restart the WSL backend on the new distro. Sessions still running on the current distro will be interrupted.", "Switch distro")
        } else if next.only {
            ("Run only the WSL backend?", "T3 Code will restart and start only the WSL backend. Your Windows-side projects won't be accessible until you turn this off again.", "Restart and enable")
        } else {
            ("Re-enable the Windows backend?", "T3 Code will restart and bring the Windows backend back up alongside WSL.", "Restart and disable")
        };
        let mut buttons = row().w_full().gap(8.0).justify_end()
            .child(kit::Button::new("Cancel").variant("outline").on_press(close).build(t));
        if enabling {
            buttons = buttons.child(kit::Button::new("Use only WSL").variant("outline").on_press(|s: &mut App| {
                let state = &mut s.ui.settings.connections.wsl;
                if let Some(mut next) = state.confirm.take() {
                    next.only = true;
                    state.save(next);
                }
            }).build(t));
        }
        let variant = if !next.enabled || (!enabling && next.only && !previous.only) { "destructive" } else { "default" };
        kit::Dialog::new("wsl-confirm", title).open(true).alert().description(description).on_close(close)
            .child(buttons.child(kit::Button::new(action).variant(variant).on_press(move |s: &mut App| {
                let state = &mut s.ui.settings.connections.wsl;
                if let Some(mut next) = state.confirm.take() {
                    if enabling { next.only = false; }
                    state.save(next);
                }
            }).build(t)))
            .build(t, layers);
    }

    fn setting_row(t: &T, title: &str, description: &str, status: Option<&str>, control: El) -> El {
        let mut copy = col().grow(1.0).min_w(0.0).gap(4.0)
            .child(text(title.to_owned()).key(crate::settings::title_key(title)).font(theme::SM_MEDIUM).color(t.c.foreground))
            .child(text(description.to_owned()).font(theme::TEXT_XS.lh(18.0)).color(t.c.muted_foreground).wrap());
        if let Some(status) = status {
            copy = copy.child(text(status.to_owned()).font(theme::TEXT_XS).color(t.c.destructive).wrap());
        }
        row().w_full().px(16.0).py(12.0).gap(32.0).center_y().child(copy).child(control)
    }
}
