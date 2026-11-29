//! DevicePanel over MJPEG: the environment's simulators and emulators, `device.open` for this
//! thread, and the opened iOS simulator's screen from serve-sim's `stream.mjpeg`, driven through
//! serve-sim's input socket. Every other stream is H.264, which this app can't decode.

pub(crate) mod h264;
mod duo;
mod input;
mod inspect;
mod model;
mod motion;
mod setup;
mod video;
mod viewport;
mod webrtc;

pub use viewport::Viewport;

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::{El, Key, Phase, Pixels, TextEdit, Tx, col, el, icon, row, text};
use serde_json::{Value, json};

use crate::theme::{self, AlphaMul, T};
use crate::{App, data, icons, kit};

pub const STATE: &str = "subscribeDeviceState";
/// `FIRST_FRAME_TIMEOUT_MS` in the web's stream client.
const FIRST_FRAME: Duration = Duration::from_secs(15);
const STREAM_FAILED: &str = "Could not receive the device stream. Reconnect to try again.";
const NO_VIDEO: &str = "No video received from the device. Reconnect to try again.";

#[derive(Default)]
pub struct Ui {
    /// `device.open` in flight: its request, the device's key and whether it was running.
    opening: Vec<(u64, String, bool)>,
    listing: Option<u64>,
    error: Option<String>,
    /// The device this panel shows, once picked; otherwise the thread's newest session.
    selected: Option<String>,
    /// Back at the list with a session still open.
    browsing: bool,
    stream: Option<Stream>,
    /// A recorded `DeviceServiceState` for scenes, which have no connection.
    fixture: Option<Value>,
    menu: Option<Menu>,
    /// `device.close` with shutdown in flight.
    powering_off: Option<(u64, super::Surface, String)>,
    /// The Device tools side panel and its fields.
    tools: Option<Tools>,
    /// The device floating over the chat (web's mini player).
    float: Option<Float>,
    /// Discovery warnings dismissed this session, by host and detail.
    dismissed: Vec<String>,
    setup: setup::Setup,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Menu {
    More,
    TextSize,
    Rotate,
}

#[derive(Default)]
struct Tools {
    url: TextEdit,
    app: TextEdit,
    latitude: TextEdit,
    longitude: TextEdit,
    permission_app: TextEdit,
    permission: usize,
    push: TextEdit,
    /// Scenes open the panel scrolled to its end, where the event log is.
    to_end: bool,
    /// The open dropdown, by its key.
    select: Option<&'static str>,
}

struct Float {
    key: String,
    /// `[x, y, width]` once moved or resized; the default sits top right.
    frame: Option<[f32; 3]>,
    start: Option<[f32; 4]>,
    area: [f32; 4],
}

struct Stream {
    key: String,
    transport: Transport,
    android: bool,
    /// The device's host kind: `local`, `ssh`, `simlock` or `eas`.
    kind: String,
    pixels: Pixels,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    /// The media ticket request the stream URL waits on.
    ticket: Option<u64>,
    started: Instant,
    seen: u64,
    input: Option<input::Input>,
    /// `device.detail`, then each `device.action`, in flight; the newest `DeviceDetail`.
    detail: Option<u64>,
    info: Option<Value>,
    /// Web's "Overlay element frames": the screen's accessibility elements while on.
    ax: Option<inspect::Feed<Option<Vec<inspect::AxElement>>>>,
    /// The iOS event log, streaming while its section is open.
    log: Option<inspect::Feed<Vec<inspect::LogEntry>>>,
    feeds_seen: u64,
    /// An Android foldable's posture.
    fold: Arc<Mutex<Fold>>,
    /// Web `DeviceDuoControls`' `settledVertical` and `standVertical`: how the Duo is held, from
    /// the last settled screen and from when it went into a stand.
    duo_vertical: Option<bool>,
    stand_vertical: Option<bool>,
    /// Web `DeviceStreamView`'s "flat" presentation, which the 3D view replaces by default.
    flat: bool,
    motion: motion::Motion,
    /// An iPhone Duo's hinge and presentation in the 3D view.
    duo: duo::DuoView,
    /// The hinge angle the 3D view shows, eased to each one the device reports.
    fold_turn: model::FoldTurn,
    fold_shown: Option<f32>,
    /// Web's Magic Keyboard on an iPad Pro 13-inch's 3D view.
    keyboard: bool,
    /// When a wheel turn that sent no end of its gesture counts as let go (web's 1.2 s).
    wheel_until: Option<Instant>,
    /// A pointer on the 3D view: touching the screen at its last point, or turning the phone.
    grab: Option<Grab>,
    /// The phone the 3D view draws (the device's model, else the procedural phone) and what it was made for.
    phone: Option<(String, Arc<model::Model>)>,
    /// serve-sim's video feeds, once the media ticket arrives.
    video: Option<IosVideo>,
}

/// serve-sim's iOS video (web `readIosVideo` and `startDuoVideo`): the helper URL's parts and the
/// feeds running, stopped together when they're replaced or the stream goes.
struct IosVideo {
    base: String,
    host: String,
    device: String,
    ticket: String,
    fallback: bool,
    /// An EAS simulator: serve-sim there streams WebRTC only.
    webrtc: bool,
    feeds: Vec<Option<u32>>,
    /// The display the elected Duo feed opened on, once a Duo readout arrives.
    elected: Option<u32>,
    stop: Arc<AtomicBool>,
}

impl Drop for IosVideo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

const NO_PANEL_FEEDS: &str = "This Device Hub does not provide fixed Duo display feeds.";

/// Starts `feeds` (None the main feed, else a fixed Duo display's), replacing those running.
fn start_video(video: &mut IosVideo, feeds: Vec<Option<u32>>, stream: (&Pixels, &Arc<Mutex<Shared>>, Option<&Arc<Mutex<input::State>>>), wake: Option<rune::Waker>) {
    video.stop.store(true, Ordering::Relaxed);
    video.stop = Arc::default();
    for &feed in &feeds {
        let avcc = helper_url(&video.base, &video.device, &video.host, &video.ticket, feed, "avcc");
        let mjpeg = helper_url(&video.base, &video.device, &video.host, &video.ticket, None, "mjpeg");
        let signal = ios_signal(&video.base, &video.device, &video.host, &video.ticket);
        let base = video.base.clone();
        let fallback = video.fallback && feed.is_none();
        let webrtc_only = video.webrtc && feed.is_none();
        let (pixels, shared, stop, state, wake) = (stream.0.clone(), stream.1.clone(), video.stop.clone(), stream.2.cloned(), wake.clone());
        std::thread::spawn(move || {
            let wake = move || {
                if let Some(wake) = &wake {
                    wake();
                }
            };
            // A fixed display's feed paints only while that display shows; the other one can
            // emit its shutdown black frame.
            let present = || {
                feed.is_none_or(|id| state.as_ref().is_none_or(|state| state.lock().unwrap_or_else(|e| e.into_inner()).screen.as_ref().and_then(|s| s.screen_id) == Some(id)))
            };
            // Web `switchToWebRtc`: `locked` (serve-sim said WebRTC only) switches even when /api
            // doesn't answer; otherwise only when /api says the device streams WebRTC.
            let switch = |locked: bool| -> Option<Result<(), String>> {
                let settings = signal.probe().or_else(|| locked.then(webrtc::Settings::default))?;
                let sink = webrtc::Sink { pixels: &pixels, shared: &shared, stop: &stop, wake: &wake };
                Some(webrtc::run(&signal, &settings, &webrtc::toward(&base), &sink))
            };
            if fallback {
                video::prime(&mjpeg);
            }
            let result = if webrtc_only {
                switch(true).unwrap_or(Ok(()))
            } else {
                match video::read_avcc(&avcc, &pixels, &shared, &stop, &wake, &present) {
                    Ok(()) => Ok(()),
                    Err(video::Failure::WebRtc) if feed.is_none() => switch(true).unwrap_or(Ok(())),
                    Err(video::Failure::Decoder(_)) if fallback => match read_stream(&mjpeg, &pixels, &shared, &stop, &wake) {
                        Ok(()) => Ok(()),
                        Err(e) => switch(false).unwrap_or_else(|| Err(e.to_owned())),
                    },
                    Err(video::Failure::Decoder(e)) => Err(e),
                    Err(video::Failure::Missing) if feed.is_some() => Err(NO_PANEL_FEEDS.to_owned()),
                    Err(video::Failure::WebRtc | video::Failure::Missing | video::Failure::Stream) => Err(STREAM_FAILED.to_owned()),
                }
            };
            if let Err(failed) = result
                && !stop.load(Ordering::Relaxed)
            {
                shared.lock().unwrap_or_else(|e| e.into_inner()).failed = Some(failed);
                wake();
            }
        });
    }
    video.feeds = feeds;
}

#[derive(Clone, Copy, Debug)]
enum Grab {
    Touch(f64, f64),
    Orbit(f32, f32),
}

#[derive(Default)]
struct Shared {
    frames: u64,
    /// Web's `connecting` after `hasFrame`: since when a shown feed has been reconnecting.
    waiting: Option<Instant>,
    failed: Option<String>,
    capturing: bool,
    capture_failed: Option<String>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn state(app: &App) -> Option<&Value> {
    app.ui.panel.device.fixture.as_ref().or_else(|| app.src.net_ref()?.resource(STATE, json!({}))).filter(|v| v.get("error").is_none())
}

/// Every host: the wire splits EAS and Simlock hosts out of `hosts`.
fn hosts(state: &Value) -> impl Iterator<Item = &Value> {
    ["hosts", "easHosts", "simlockHosts"].into_iter().flat_map(move |key| state[key].as_array().into_iter().flatten())
}

fn host<'a>(state: &'a Value, id: &str) -> Option<&'a Value> {
    hosts(state).find(|h| h["id"] == id)
}

fn key(host: &str, device: &str) -> String {
    format!("{host}\u{0}{device}")
}

/// The session this panel shows for `thread`: the picked device's, else the newest.
fn session<'a>(state: &'a Value, thread: &str, selected: Option<&str>) -> Option<&'a Value> {
    let mut sessions: Vec<&Value> = state["sessions"].as_array().into_iter().flatten().filter(|s| s["threadId"] == thread).collect();
    sessions.sort_by_key(|s| std::cmp::Reverse(data::s(s, "openedAt").to_owned()));
    let picked = selected.and_then(|k| sessions.iter().copied().find(|s| key(data::s(s, "hostId"), data::s(s, "deviceId")) == k));
    if selected.is_some() { picked } else { sessions.first().copied() }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Transport {
    /// serve-sim's H.264 `stream.avcc`, falling back to its MJPEG where it serves one, and to
    /// WebRTC where serve-sim is locked to it.
    Avcc { mjpeg: bool },
    /// serve-emu's socket of H.264 packets, which also takes the emulator's input; video moves to
    /// WebRTC when serve-emu advertises it.
    Semu,
    /// EAS: serve-sim there streams WebRTC only.
    WebRtc,
}

fn host_kind<'a>(state: &'a Value, session: &Value) -> &'a str {
    host(state, data::s(session, "hostId")).map_or("local", |h| data::s(h, "kind"))
}

/// Web's choice: Simlock streams AVCC only and EAS only WebRTC; on local and SSH hosts iOS
/// simulators stream AVCC (MJPEG as the fallback) and Android emulators through serve-emu.
fn transport(state: &Value, session: &Value) -> Transport {
    match host_kind(state, session) {
        "eas" => Transport::WebRtc,
        "simlock" => Transport::Avcc { mjpeg: false },
        _ if session["platform"] == "android" => Transport::Semu,
        _ => Transport::Avcc { mjpeg: true },
    }
}

fn encode(value: &str) -> String {
    value.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// serve-sim's `stream.<ext>` behind the server's device-hub proxy, with the media ticket and host.
fn helper_url(base: &str, device: &str, host: &str, ticket: &str, panel: Option<u32>, ext: &str) -> String {
    format!(
        "{}/api/device-hub/vendor/serve-sim/helper/{}{}/stream.{ext}?wsTicket={}&hostId={}",
        base.trim_end_matches('/'),
        encode(device),
        panel.map_or(String::new(), |id| format!("/panel/{id}")),
        encode(ticket),
        encode(host)
    )
}

/// serve-sim's `/api` and WebRTC signalling behind the device-hub proxy, with the media ticket.
fn ios_signal(base: &str, device: &str, host: &str, ticket: &str) -> webrtc::Signal {
    let query = format!("wsTicket={}&hostId={}", encode(ticket), encode(host));
    let hub = format!("{}/api/device-hub/vendor/serve-sim", base.trim_end_matches('/'));
    let helper = format!("{hub}/helper/{}/webrtc", encode(device));
    webrtc::Signal { api: format!("{hub}/api?device={}&{query}", encode(device)), offer: format!("{helper}/offer?{query}"), close: format!("{helper}/close?{query}"), auth: None }
}

/// serve-emu's `/api` and WebRTC signalling, with the environment's credential as its socket uses.
fn android_signal(base: &str, device: &str, host: &str, auth: &s5_net::Auth) -> webrtc::Signal {
    let query = format!("device={}&hostId={}", encode(device), encode(host));
    let hub = format!("{}/api/device-hub/vendor/serve-emu", base.trim_end_matches('/'));
    webrtc::Signal { api: format!("{hub}/api?{query}"), offer: format!("{hub}/webrtc/offer?{query}"), close: format!("{hub}/webrtc/close?{query}"), auth: Some(auth.clone()) }
}

/// The boundary of a `multipart/x-mixed-replace` content type.
fn boundary(content_type: &str) -> Option<String> {
    let value = content_type.split(';').find_map(|p| p.trim().strip_prefix("boundary="))?;
    let value = value.trim_matches('"');
    (!value.is_empty()).then(|| value.to_owned())
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}

/// Takes the first whole part out of `buf`, by its `Content-Length` or else the next boundary.
fn take_part(buf: &mut Vec<u8>, boundary: &str) -> Option<Vec<u8>> {
    let marker = format!("--{boundary}");
    let start = find(buf, marker.as_bytes(), 0)?;
    let headers_at = start + marker.len();
    let head_end = find(buf, b"\r\n\r\n", headers_at)?;
    let headers = String::from_utf8_lossy(&buf[headers_at..head_end]);
    let length = headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim().eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok()).flatten()
    });
    let body_start = head_end + 4;
    let body_end = match length {
        Some(n) if buf.len() >= body_start + n => body_start + n,
        Some(_) => return None,
        None => find(buf, format!("\r\n{marker}").as_bytes(), body_start)?,
    };
    let body = buf[body_start..body_end].to_vec();
    buf.drain(..body_end);
    Some(body)
}

/// Reads the stream until it ends or the panel lets go, painting only the newest whole frame.
fn read_stream(url: &str, pixels: &Pixels, shared: &Mutex<Shared>, stop: &AtomicBool, wake: &dyn Fn()) -> Result<(), &'static str> {
    let response = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).build().get(url).call().map_err(|_| STREAM_FAILED)?;
    let boundary = boundary(response.header("content-type").unwrap_or_default()).ok_or(STREAM_FAILED)?;
    let mut reader = response.into_reader();
    let (mut buf, mut chunk) = (Vec::new(), vec![0u8; 64 * 1024]);
    while !stop.load(Ordering::Relaxed) {
        let n = reader.read(&mut chunk).map_err(|_| STREAM_FAILED)?;
        if n == 0 {
            return Err(STREAM_FAILED);
        }
        buf.extend_from_slice(&chunk[..n]);
        let mut newest = None;
        while let Some(part) = take_part(&mut buf, &boundary) {
            newest = Some(part);
        }
        if buf.len() > 32 * 1024 * 1024 {
            return Err(STREAM_FAILED);
        }
        if let Some(jpeg) = newest
            && let Ok(image) = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
        {
            let rgba = image.to_rgba8();
            video::paint(pixels, shared, wake, rgba.width(), rgba.height(), rgba.into_raw());
        }
    }
    Ok(())
}

fn request(app: &mut App, method: &str, payload: Value) -> Option<u64> {
    app.src.net().map(|n| n.request(method, payload))
}

fn open(app: &mut App, device: &Value) {
    let Some((thread, _)) = super::context(app) else { return };
    let (host, id) = (data::s(device, "hostId").to_owned(), data::s(device, "id").to_owned());
    let payload = json!({"threadId": thread, "hostId": host, "deviceId": id, "platform": device["platform"]});
    let target = super::tabs::Target::Device {
        host: host.clone(), device: id.clone(), name: data::s(device, "name").to_owned(), title: None,
    };
    let device_key = key(&host, &id);
    let before = app.ui.panel.surfaces.len();
    let tab_id = super::tabs::open(app, target);
    let surfaces = &mut app.ui.panel.surfaces;
    let appended = surfaces.len() > before;
    if let Some(index) = surfaces.iter().position(|&surface| surface == super::Surface::Device) {
        let tab = super::Surface::Tab(tab_id);
        surfaces.remove(index);
        if appended && surfaces.last() == Some(&tab) {
            surfaces.pop();
            surfaces.insert(index, tab);
        }
    }
    if app.ui.panel.device.opening.iter().any(|(_, pending, _)| pending == &device_key) {
        return;
    }
    let booted = device["booted"] == true;
    if let Some(request) = request(app, "device.open", payload) {
        app.ui.panel.device.opening.push((request, device_key, booted));
    }
}

pub(super) fn browse(app: &mut App) {
    let ui = &mut app.ui.panel.device;
    ui.selected = None;
    ui.browsing = true;
    ui.error = None;
}

pub(super) fn select_tab(app: &mut App, host: &str, device: &str) {
    let ui = &mut app.ui.panel.device;
    let selected = key(host, device);
    if ui.selected.as_ref() != Some(&selected) {
        ui.error = None;
        ui.tools = None;
    }
    ui.selected = Some(selected);
    ui.browsing = false;
}


fn refresh(app: &mut App) {
    app.ui.panel.device.error = None;
    app.ui.panel.device.listing = request(app, "device.list", json!({}));
}

/// Keeps one stream for the shown session while the Device surface is on screen.
fn sync_stream(app: &mut App, tx: &mut Tx) {
    let in_panel = app.ui.shell.panel_open && app.ui.panel.active.is_some_and(|surface| super::tabs::is_device(app, surface)) && !app.ui.panel.device.browsing;
    let floating = app.ui.panel.device.float.as_ref().map(|f| f.key.clone());
    let wanted = (in_panel || floating.is_some())
        .then(|| {
            let (thread, _) = super::context(app)?;
            let state = state(app)?;
            let pick = if in_panel { app.ui.panel.device.selected.as_deref() } else { floating.as_deref() };
            let session = session(state, &thread, pick)?;
            let (host, device) = (data::s(session, "hostId").to_owned(), data::s(session, "deviceId").to_owned());
            Some((host, device, transport(state, session), session["platform"] == "android", host_kind(state, session).to_owned()))
        })
        .flatten();
    let ui = &mut app.ui.panel.device;
    if ui.stream.as_ref().map(|s| s.key.clone()) == wanted.as_ref().map(|(h, d, ..)| key(h, d)) {
        return;
    }
    ui.stream = None;
    ui.menu = None;
    let Some((host, device, transport, android, kind)) = wanted else { return };
    if app.ui.panel.device.fixture.is_some() {
        app.ui.panel.device.stream = Some(fixture_stream(key(&host, &device), transport, android, kind));
        return;
    }
    let mut stream = Stream {
        key: key(&host, &device),
        transport,
        android,
        kind,
        pixels: Pixels::new(),
        shared: Arc::default(),
        stop: Arc::default(),
        ticket: None,
        started: Instant::now(),
        seen: 0,
        input: None,
        detail: None,
        info: None,
        ax: None,
        log: None,
        feeds_seen: 0,
        fold: Arc::default(),
        duo_vertical: None,
        stand_vertical: None,
        flat: false,
        motion: motion::Motion::default(),
        duo: duo::DuoView::default(),
        fold_turn: model::FoldTurn::default(),
        fold_shown: None,
        keyboard: false,
        wheel_until: None,
        grab: None,
        phone: None,
        video: None,
    };
    let wake = app.ui.panel.waker.clone();
    let wake = move || {
        if let Some(wake) = &wake {
            wake();
        }
    };
    let net = app.src.net_ref().map(|n| (n.base_url().to_owned(), n.auth().clone()));
    match (transport, net) {
        (Transport::Semu, Some((base, auth))) => {
            let (input, rx) = input::Input::channel(true);
            let signal = android_signal(&base, &device, &host, &auth);
            let query = format!("device={}&frame-meta=1&hostId={}", encode(&device), encode(&host));
            video::spawn_semu(base, auth, query, signal, rx, input.state.clone(), stream.pixels.clone(), stream.shared.clone(), stream.stop.clone(), wake);
            stream.input = Some(input);
        }
        (_, Some((base, auth))) => {
            stream.input = Some(input::Input::open(base, auth, &host, &device, wake));
            stream.ticket = app.src.net().map(|n| n.http_request("POST", "/api/auth/websocket-ticket/media", json!({})));
        }
        (_, None) => {}
    }
    if stream.input.is_none() || (transport != Transport::Semu && stream.ticket.is_none()) {
        stream.shared.lock().unwrap_or_else(|e| e.into_inner()).failed = Some(STREAM_FAILED.to_owned());
    }
    if runs_host_commands(&stream.kind) {
        stream.detail = request(app, "device.detail", json!({"hostId": host, "deviceId": device}));
    }
    app.ui.panel.device.stream = Some(stream);
    tx.wake_after(FIRST_FRAME);
}

/// A stream with one plain frame for scenes: the panel's chrome without a simulator.
fn fixture_stream(key: String, transport: Transport, android: bool, kind: String) -> Stream {
    let shared = Shared { frames: 1, ..Default::default() };
    let foreground = if android { json!({"id": "com.example.app", "name": "Example"}) } else { json!({"id": "com.example.app", "name": "Example", "version": "1.0"}) };
    Stream {
        key,
        transport,
        android,
        kind,
        pixels: fixture_screen(393, 852),
        shared: Arc::new(Mutex::new(shared)),
        stop: Arc::default(),
        ticket: None,
        started: Instant::now(),
        seen: 0,
        input: None,
        detail: None,
        info: Some(json!({"settings": {"appearance": "light", "textSize": "default", "reduceMotion": false, "increaseContrast": true, "networkEnabled": true, "liquidGlass": "clear", "colorFilter": "none"}, "foregroundApp": foreground})),
        ax: None,
        log: None,
        feeds_seen: 0,
        fold: Arc::default(),
        duo_vertical: None,
        stand_vertical: None,
        flat: false,
        motion: motion::Motion::default(),
        duo: duo::DuoView::default(),
        fold_turn: model::FoldTurn::default(),
        fold_shown: None,
        keyboard: false,
        wheel_until: None,
        grab: None,
        phone: None,
        video: None,
    }
}

fn fixture_screen(w: u32, h: u32) -> Pixels {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for _ in 0..w {
            let k = y as f32 / h as f32;
            rgba.extend_from_slice(&[(40. + 60. * k) as u8, (90. + 40. * k) as u8, (200. - 60. * k) as u8, 255]);
        }
    }
    let pixels = Pixels::new();
    pixels.set(w, h, rgba);
    pixels
}

/// What this device's buttons send, once serve-sim admits input.
fn input(app: &App) -> Option<&input::Input> {
    app.ui.panel.device.stream.as_ref()?.input.as_ref()
}

/// Web's notice while the input socket reconnects under a live picture.
fn input_lost(stream: &Stream, t: &T) -> Option<El> {
    let admitted = stream.input.as_ref()?.state.lock().unwrap_or_else(|e| e.into_inner()).admitted;
    (!admitted).then(|| stage_note("Input disconnected, reconnecting\u{2026}", t))
}

fn stage_note(label: &str, t: &T) -> El {
    row().role("status").px(8.).py(4.).radius(6.).fill(t.c.background.alpha_mul(0.85)).child(text(label.to_owned()).font(theme::TEXT_XS).color(t.c.muted_foreground))
}

/// Web `DeviceStreamView`'s choice between the screen and its loading view.
#[derive(Debug, PartialEq)]
enum Showing {
    Failed(String),
    Connecting,
    Live,
    /// Web's `retainingFrame`: the 3D phone keeps the last frame while its feed reconnects, with
    /// the note once the device has been silent for `WAIT_NOTICE`.
    Retained { notice: bool },
}

const WAIT_NOTICE: Duration = Duration::from_secs(2);

/// `connected`: the input socket is admitted, which web's `retainingFrame` also asks for.
fn showing(shared: &Shared, connected: bool, three: bool, now: Instant) -> Showing {
    if let Some(failed) = &shared.failed {
        return Showing::Failed(failed.clone());
    }
    match shared.waiting {
        _ if shared.frames == 0 => Showing::Connecting,
        None => Showing::Live,
        Some(since) if three && connected => Showing::Retained { notice: now.saturating_duration_since(since) >= WAIT_NOTICE },
        Some(_) => Showing::Connecting,
    }
}

/// Web's `FIRST_FRAME_TIMEOUT_MS`: no first frame, or none since a shown feed dropped.
fn gives_up(shared: &Shared, started: Instant, now: Instant) -> bool {
    let since = match shared.waiting {
        Some(since) => since,
        None if shared.frames == 0 => started,
        None => return false,
    };
    shared.failed.is_none() && now.saturating_duration_since(since) >= FIRST_FRAME
}

fn input_ready(app: &App) -> bool {
    app.ui.panel.device.fixture.is_some() || input(app).is_some_and(|i| i.state.lock().unwrap_or_else(|e| e.into_inner()).ready())
}

/// `device.action` on the shown device; its reply is the device's new `DeviceDetail`.
fn act(app: &mut App, action: Value) {
    let Some((host, device)) = app.ui.panel.device.stream.as_ref().and_then(|s| s.key.split_once('\u{0}')).map(|(h, d)| (h.to_owned(), d.to_owned())) else { return };
    let mut payload = action;
    payload["hostId"] = json!(host);
    payload["deviceId"] = json!(device);
    let id = request(app, "device.action", payload);
    if let Some(stream) = app.ui.panel.device.stream.as_mut() {
        stream.detail = id;
    }
}

/// serve-sim's PNG screenshot, saved to Downloads as web's download.
fn screenshot(app: &mut App, name: &str) {
    let Some(net) = app.src.net_ref() else { return };
    let (base, auth) = (net.base_url().to_owned(), net.auth().clone());
    let wake = app.ui.panel.waker.clone();
    let Some(stream) = app.ui.panel.device.stream.as_ref() else { return };
    let Some((host, device)) = stream.key.split_once('\u{0}') else { return };
    let mut shared = stream.shared.lock().unwrap_or_else(|e| e.into_inner());
    if shared.capturing {
        return;
    }
    shared.capturing = true;
    drop(shared);
    let query = format!("device={}&hostId={}", encode(device), encode(host));
    let file: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
    let file = format!("{file}-{}.png", data::now_ms());
    let shared = stream.shared.clone();
    let path = format!("/api/device-hub/vendor/{}/api/screenshot", if stream.transport == Transport::Semu { "serve-emu" } else { "serve-sim" });
    std::thread::spawn(move || {
        let saved = s5_net::api_post_read(&base, &auth, &path, &query, 64 << 20)
            .map_err(|e| format!("Screenshot capture failed ({e}). Try again."))
            .and_then(|png| if png.is_empty() { Err("The device returned an empty screenshot. Try again.".to_owned()) } else { Ok(png) })
            .and_then(|png| {
                let dir = super::browser::downloads_dir();
                let _ = std::fs::create_dir_all(&dir);
                let path = super::browser::unique_path(&dir, &file).ok_or("Could not save the screenshot.")?;
                std::fs::write(path, png).map_err(|e| e.to_string())
            });
        let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
        shared.capturing = false;
        shared.capture_failed = saved.err();
        drop(shared);
        if let Some(wake) = &wake {
            wake();
        }
    });
}

/// Web's "Power off device": closes the session with shutdown, then the surface.
fn power_off(app: &mut App) {
    let Some((thread, _)) = super::context(app) else { return };
    let Some((host, device)) = app.ui.panel.device.stream.as_ref().and_then(|s| s.key.split_once('\u{0}')).map(|(h, d)| (h.to_owned(), d.to_owned())) else { return };
    app.ui.panel.device.menu = None;
    if let Some(surface) = app.ui.panel.active {
        app.ui.panel.device.powering_off = request(app, "device.close", json!({"threadId": thread, "hostId": host, "deviceId": device, "shutdown": true}))
            .map(|request| (request, surface, thread));
    }
}

/// Web's `DeviceDuoGlyph`: the Duo's fold shapes (upright, or a quarter turn for a flat phone)
/// and its stands, which also stand for an Android foldable's postures.
static CLOSED: rune::Icon = rune::Icon { name: "fold-closed", view: 24.0, body: "<rect x=\"5.8\" y=\"3\" width=\"12.4\" height=\"18\" rx=\"2.2\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/><circle cx=\"15.4\" cy=\"5.7\" r=\".6\" fill=\"currentColor\"/><path d=\"M10.6 18.2h2.8\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>" };
static CLOSED_ROTATED: rune::Icon = rune::Icon { name: "fold-closed-rotated", view: 24.0, body: "<rect x=\"3\" y=\"5.8\" width=\"18\" height=\"12.4\" rx=\"2.2\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/><circle cx=\"18.3\" cy=\"15.4\" r=\".6\" fill=\"currentColor\"/><path d=\"M5.8 10.6v2.8\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>" };
static BOOK: rune::Icon = rune::Icon { name: "fold-book", view: 24.0, body: "<path d=\"M4.6 18.1V5.9Q4.6 4.9 5.9 4.9L12 7.5L18.1 4.9Q19.4 4.9 19.4 5.9V18.1Q19.4 19.1 18.1 19.1L12 16.5L5.9 19.1Q4.6 19.1 4.6 18.1Z\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>" };
static BOOK_ROTATED: rune::Icon = rune::Icon { name: "fold-book-rotated", view: 24.0, body: "<path d=\"M5.9 4.6L18.1 4.6Q19.1 4.6 19.1 5.9L16.5 12L19.1 18.1Q19.1 19.4 18.1 19.4L5.9 19.4Q4.9 19.4 4.9 18.1L7.5 12L4.9 5.9Q4.9 4.6 5.9 4.6Z\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>" };
static OPEN: rune::Icon = rune::Icon { name: "fold-open", view: 24.0, body: "<rect x=\"2.5\" y=\"5\" width=\"19\" height=\"14\" rx=\"2.4\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/><path d=\"M10.5 16.3h3\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>" };
static OPEN_ROTATED: rune::Icon = rune::Icon { name: "fold-open-rotated", view: 24.0, body: "<rect x=\"5\" y=\"2.5\" width=\"14\" height=\"19\" rx=\"2.4\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/><path d=\"M7.7 10.5v3\" stroke=\"currentColor\" stroke-width=\"1.35\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>" };
static LAPTOP: rune::Icon = rune::Icon { name: "stance-laptop", view: 22.0, body: "<path d=\"M2.7351 15.9857 L15.8128 14.4159 L14.4114 6.3787 C14.1943 5.134 13.1275 4.2319 12.0283 4.3639 L2.9308 5.4559 C1.8317 5.5879 1.1167 6.7038 1.3337 7.9485 L2.7351 15.9857 Z M2.7351 15.9857 L15.8128 14.4159 L19.9103 15.8914 C20.5449 16.1199 20.1683 16.4121 19.0692 16.5441 L9.9717 17.6361 C8.8725 17.7681 7.4672 17.6898 6.8326 17.4612 L2.7351 15.9857 Z\" stroke=\"currentColor\" stroke-width=\"1.25\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>" };
static TENT: rune::Icon = rune::Icon { name: "stance-tent", view: 22.0, body: "<path d=\"M3.2522 5.7267 L18.7478 4.4816 L16.696 12.7017 C16.3782 13.9748 15.0649 15.0915 13.7626 15.1962 L2.983 16.0623 C1.6807 16.167 0.8826 15.2199 1.2004 13.9468 L3.2522 5.7267 Z M3.2522 5.7267 L18.7478 4.4816 L20.7996 13.6909 C21.1174 15.1172 20.3193 16.3581 19.017 16.4628 L8.2374 17.3289 C6.9351 17.4336 5.6218 16.3623 5.304 14.936 L3.2522 5.7267 Z\" stroke=\"currentColor\" stroke-width=\"1.25\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"/>" };

const FOLD_PATH: &str = "/api/device-hub/vendor/serve-emu/api/fold";
const FOLD_TIMEOUT: Duration = Duration::from_secs(12);
const FOLD_RETRY: Duration = Duration::from_secs(3);
/// Web `bindPhoneTrackpad`'s wait before a wheel turn without an end counts as let go.
const WHEEL_IDLE: Duration = Duration::from_millis(1200);

/// Web's `AndroidFoldState`: serve-emu's readout of an emulated foldable.
#[derive(Clone, Debug, PartialEq)]
struct FoldState {
    supported: bool,
    posture: Option<String>,
    hinge_angle: Option<f64>,
}

impl FoldState {
    /// Web's `foldAngle`.
    fn angle(&self) -> f64 {
        self.hinge_angle.unwrap_or(if self.posture.as_deref() == Some("closed") { 0. } else { 180. })
    }
}

fn parse_fold(body: &[u8]) -> Result<FoldState, String> {
    let bad = || "Unexpected Android fold response.".to_owned();
    let payload: Value = serde_json::from_slice(body).map_err(|_| bad())?;
    let fold = &payload["fold"];
    if payload["ok"] != true || !fold.is_object() {
        return Err(bad());
    }
    let posture = match &fold["posture"] {
        Value::Null => None,
        Value::String(p) if matches!(p.as_str(), "closed" | "half_opened" | "opened" | "flipped" | "tent") => Some(p.clone()),
        _ => return Err(bad()),
    };
    let hinge_angle = match &fold["hingeAngle"] {
        Value::Null => None,
        angle => Some(angle.as_f64().ok_or_else(bad)?),
    };
    Ok(FoldState { supported: fold["supported"].as_bool().ok_or_else(bad)?, posture, hinge_angle })
}

/// Web's fold error: serve-emu's own reason, else the status.
fn fold_error(error: &str) -> String {
    if error.contains("timed out") {
        return "Fold command timed out.".into();
    }
    if let Some(reason) = serde_json::from_str::<Value>(error).ok().and_then(|v| v["error"].as_str().map(str::to_owned)) {
        return reason;
    }
    match error.strip_prefix("HTTP ") {
        Some(code) if code.parse::<u16>().is_ok() => format!("Fold command failed ({code})."),
        _ => error.to_owned(),
    }
}

/// `DeviceAndroidFoldControls`' state, shared with its request threads.
#[derive(Default)]
struct Fold {
    state: Option<FoldState>,
    /// The hinge angle shown: the readout's, or the posture a change asked for while it runs.
    angle: Option<f64>,
    /// The screen size the readout is for; a posture change resizes the screen, so a new size reads again.
    read_for: Option<(u32, u32)>,
    pending: bool,
    error: Option<String>,
    rev: u64,
}

impl Fold {
    /// Whether to read for a screen of `size`: a change in flight owns the posture.
    fn wants_read(&mut self, size: (u32, u32)) -> bool {
        let wants = !self.pending && size.0 > 0 && self.read_for != Some(size);
        if wants {
            self.read_for = Some(size);
        }
        wants
    }

    /// A readout for `size`; false once it is stale and the reader should stop.
    fn read(&mut self, size: (u32, u32), read: Result<FoldState, String>) -> Option<bool> {
        if self.pending || self.read_for != Some(size) {
            return Some(false);
        }
        let fold = read.ok()?;
        self.angle = fold.supported.then(|| fold.angle());
        self.state = Some(fold);
        self.rev += 1;
        Some(true)
    }

    /// Starts a change to `posture`, showing its angle; false while another runs.
    fn begin(&mut self, posture: &str) -> bool {
        if self.pending {
            return false;
        }
        (self.pending, self.error) = (true, None);
        self.angle = Some(if posture == "closed" { 0. } else { 180. });
        self.rev += 1;
        true
    }

    /// A change's result. A failure restores the angle and says why, and either way the
    /// readout runs again, so the panel recovers wherever the hinge really ended up.
    fn finish(&mut self, result: Result<FoldState, String>) {
        self.pending = false;
        match result {
            Ok(fold) => {
                self.angle = Some(fold.angle());
                self.state = Some(fold);
            }
            Err(e) => {
                self.angle = self.state.as_ref().filter(|f| f.supported).map(FoldState::angle);
                self.error = Some(e);
            }
        }
        self.read_for = None;
        self.rev += 1;
    }
}

/// Web's `androidFoldReadAtom`: reads the posture for each screen size, every three seconds
/// until it answers.
fn read_fold(stream: &Stream, hub: (String, s5_net::Auth, String, String, impl Fn() + Send + 'static)) {
    let size = stream.pixels.size();
    if !stream.fold.lock().unwrap_or_else(|e| e.into_inner()).wants_read(size) {
        return;
    }
    let (base, auth, host, device, wake) = hub;
    let (shared, stop) = (stream.fold.clone(), stream.stop.clone());
    let query = format!("device={}&hostId={}", encode(&device), encode(&host));
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let read = s5_net::api_get(&base, &auth, FOLD_PATH, &query, 1 << 16).and_then(|body| parse_fold(&body));
            match shared.lock().unwrap_or_else(|e| e.into_inner()).read(size, read) {
                Some(true) => return wake(),
                Some(false) => return,
                None => std::thread::sleep(FOLD_RETRY),
            }
        }
    });
}

/// Web's Fold device and Unfold device.
fn change_fold(app: &mut App, posture: &'static str) {
    if !input_ready(app) {
        return;
    }
    let Some((base, auth, host, device, wake)) = hub(app) else { return };
    let Some(shared) = app.ui.panel.device.stream.as_ref().map(|s| s.fold.clone()) else { return };
    if !shared.lock().unwrap_or_else(|e| e.into_inner()).begin(posture) {
        return;
    }
    let query = format!("device={}&hostId={}", encode(&device), encode(&host));
    std::thread::spawn(move || {
        let result = s5_net::api_post_json(&base, &auth, FOLD_PATH, &query, &json!({"posture": posture}), FOLD_TIMEOUT, 1 << 16)
            .map_err(|e| fold_error(&e))
            .and_then(|body| parse_fold(&body));
        shared.lock().unwrap_or_else(|e| e.into_inner()).finish(result);
        wake();
    });
}

/// The shown device's name, as the device list has it.
fn device_name<'a>(app: &'a App, stream: &Stream) -> &'a str {
    let Some((host, device)) = stream.key.split_once('\u{0}') else { return "" };
    state(app)
        .and_then(|st| st["devices"].as_array())
        .into_iter()
        .flatten()
        .find(|d| d["hostId"] == host && d["id"] == device)
        .map_or("", |d| data::s(d, "name"))
}

fn screen_state(stream: &Stream) -> Option<input::Screen> {
    stream.input.as_ref()?.state.lock().unwrap_or_else(|e| e.into_inner()).screen.clone()
}

/// Web's `phoneUnavailableReason`, for what this app can't draw in 3D yet too.
fn unavailable_3d(app: &App, stream: &Stream) -> Option<&'static str> {
    if model::model_id(stream.android, device_name(app, stream)) == Some("iphone-duo") && !screen_state(stream).is_some_and(|s| s.supports_hinge) {
        return Some("iPhone Duo 3D requires Device Hub 0.11.0 or newer");
    }
    stream.ax.is_some().then_some("Turn off accessibility frames to use 3D")
}

fn streaming(stream: &Stream) -> bool {
    let shared = stream.shared.lock().unwrap_or_else(|e| e.into_inner());
    shared.frames > 0 && shared.failed.is_none()
}

/// Web's `showPhone`: the 3D view, unless the device is flat, not streaming or can't be drawn.
fn shows_3d(app: &App, stream: &Stream) -> bool {
    !stream.flat && stream.phone.is_some() && streaming(stream) && unavailable_3d(app, stream).is_none()
}

/// The hinge angle an Android foldable's 3D view shows, once serve-emu says it folds.
fn fold_angle(stream: &Stream) -> Option<f32> {
    stream.android.then(|| stream.fold.lock().unwrap_or_else(|e| e.into_inner()).angle).flatten().map(|a| a as f32)
}

/// Keeps the phone the 3D view draws in step with the device: its model once parsed (`now` in
/// scenes), else a foldable at its hinge angle, else web's procedural phone for its shape and display.
fn sync_phone(app: &mut App) -> bool {
    if let Some(stream) = app.ui.panel.device.stream.as_mut() {
        let target = fold_angle(stream);
        stream.fold_shown = stream.fold_turn.show(target, Instant::now());
    }
    let Some(stream) = app.ui.panel.device.stream.as_ref() else { return false };
    let name = device_name(app, stream).to_owned();
    let now = app.ui.panel.device.fixture.is_some();
    let waker = app.ui.panel.waker.clone();
    let wake = || {
        let waker = waker.clone();
        move || {
            if let Some(wake) = &waker {
                wake();
            }
        }
    };
    let id = model::model_id(stream.android, &name);
    // The bare iPad shows while the one with its keyboard loads.
    let keyboard = (stream.keyboard && id == Some(KEYBOARD_FOR)).then(|| model::model(model::KEYBOARD, now, wake())).flatten();
    let (want, build): (String, Box<dyn FnOnce() -> Arc<model::Model>>) = match (keyboard.or_else(|| id.and_then(|id| model::model(id, now, wake()))), stream.fold_shown) {
        (Some(model), _) => (format!("model:{}", Arc::as_ptr(&model) as usize), Box::new(move || model)),
        (None, Some(angle)) => {
            let (w, h) = stream.pixels.size();
            let aspect = model::fold_inner_aspect(w, h);
            (format!("fold:{angle}:{aspect}"), Box::new(move || Arc::new(model::fold(angle, aspect))))
        }
        (None, None) => {
            let (w, h) = stream.pixels.size();
            let layout = model::layout(None, w, h);
            let profile = model::profile(stream.android, &name, layout.aspect);
            (format!("{}:{}", profile.id, layout.aspect), Box::new(move || Arc::new(model::phone(&profile, layout.aspect))))
        }
    };
    let stream = app.ui.panel.device.stream.as_mut().expect("checked above");
    if stream.phone.as_ref().is_some_and(|(made, _)| *made == want) {
        return false;
    }
    stream.phone = Some((want, build()));
    true
}

/// What the compositor draws for the panel's 3D view this frame.
fn scene_3d(app: &App) -> Option<viewport::Scene> {
    let stream = app.ui.panel.device.stream.as_ref()?;
    if !shows_3d(app, stream) {
        return None;
    }
    let (_, model) = stream.phone.as_ref()?;
    let (w, h) = stream.pixels.size();
    let layout = model::layout(screen_state(stream).as_ref().map(|s| s.orientation.as_str()), w, h);
    // A foldable turns with its hinge, not its orientation; the Duo's pose presents its rotation.
    let turn = if model.faces.is_empty() && model.hinge.is_none() { layout.rotation } else { 0. };
    let parts = model.parts(stream.duo.angle);
    let screen = screen_state(stream).filter(|_| model.hinge.is_some());
    let panel = screen.as_ref().map_or(0, duo::panel);
    let world = if panel == 0 { model::world(stream.motion.rotation, turn) } else { model::world_at(stream.motion.rotation, stream.duo.pivot) };
    let bounds = model.posed_bounds(&parts);
    let eye = stream.duo.aspect.get().filter(|_| panel != 0)
        .map(|aspect| stream.duo.framing.eye(model::bounds_in(bounds, &world), aspect));
    Some(viewport::Scene {
        model: model.clone(), world, layout, pixels: stream.pixels.clone(), parts, bounds, panel,
        eye, started: stream.started, screen_size: screen.map(|screen| (screen.width, screen.height)),
        activating: panel != 0 && stream.duo.activating(now_ms()),
    })
}

/// Milliseconds on one clock, as web's `performance.now()` for the 3D view's motion.
fn now_ms() -> f64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.
}

/// Web `createPhoneInteraction` on the 3D view of `size` points: a press on the screen touches
/// it and holds the phone still, anywhere else turns the phone, which flicks or springs to rest
/// when let go.
fn grab_3d(s: &mut App, d: &rune::Drag, size: (f32, f32), tx: &mut Tx) {
    let Some(scene) = scene_3d(s) else { return };
    let camera = scene.camera(size.0 / size.1);
    let (x, y) = (d.x / size.0, d.y / size.1);
    let Some(stream) = s.ui.panel.device.stream.as_mut() else { return };
    if stream.duo.pinching() { return; }
    let ended = d.cancelled() || matches!(d.phase, Phase::Up);
    let now = now_ms();
    let duo = scene.model.hinge.is_some();
    // The Duo's touches land per display, at its raw point; a moving hinge takes none.
    let point = |stream: &mut Stream, captured: bool| {
        if !duo {
            return model::screen_point(&scene.model, &scene.world, &camera, &scene.layout, x, y, captured);
        }
        if !stream.duo.accepts_touch() {
            return None;
        }
        model::duo_point(&scene.model, &scene.parts, &scene.world, &camera, (x, y), scene.panel, &mut stream.duo.touch, captured)
    };
    let send = |stream: &Stream, phase: &str, u: f64, v: f64| {
        if let Some(input) = &stream.input {
            if duo { input.touch_raw(phase, u, v) } else { input.touch(phase, u, v) }
        }
    };
    let grab = match (stream.grab, matches!(d.phase, Phase::Down)) {
        (None, true) => {
            stream.wheel_until = None;
            match point(stream, false) {
                Some((u, v)) => {
                    choosing(stream, |m, choose| m.hold(true, now, choose));
                    send(stream, "begin", f64::from(u), f64::from(v));
                    Some(Grab::Touch(f64::from(u), f64::from(v)))
                }
                None => {
                    stream.duo.clear_hinge_anchor();
                    choosing(stream, |m, choose| m.drag_active(true, now, choose));
                    Some(Grab::Orbit(d.x, d.y))
                }
            }
        }
        (Some(Grab::Touch(u, v)), _) => {
            let (u, v) = point(stream, true).map_or((u, v), |(u, v)| (f64::from(u), f64::from(v)));
            send(stream, if ended { "end" } else { "move" }, u, v);
            Some(Grab::Touch(u, v))
        }
        (Some(Grab::Orbit(px, py)), _) => {
            stream.motion.orbit(d.x - px, d.y - py, now);
            Some(Grab::Orbit(d.x, d.y))
        }
        (None, false) => None,
    };
    if ended {
        match grab {
            Some(Grab::Orbit(..)) => choosing(stream, |m, choose| m.drag_active(false, now, choose)),
            Some(Grab::Touch(..)) => choosing(stream, |m, choose| m.hold(false, now, choose)),
            None => {}
        }
        stream.duo.touch = None;
    }
    stream.grab = if ended { None } else { grab };
    tx.wake_after(Duration::ZERO);
}

/// Web `phoneWheelNavigation` on the 3D view of `size` points: a scroll turns the phone (a
/// pinch, the Duo's, does nothing here), which flicks or springs to rest when the gesture ends.
fn wheel_3d(s: &mut App, e: rune::WheelEvent, size: (f32, f32), tx: &mut Tx) -> bool {
    let Some(stream) = s.ui.panel.device.stream.as_mut() else { return false };
    // Turning during a touch would move the point it holds on the screen.
    if stream.grab.is_some() || stream.duo.pinching() || e.mods.ctrl || e.mods.cmd {
        return true;
    }
    if e.momentum || matches!(e.phase, rune::GesturePhase::Ended) {
        if stream.wheel_until.take().is_some() {
            choosing(stream, |m, choose| m.drag_active(false, now_ms(), choose));
            tx.wake_after(Duration::ZERO);
        }
        return true;
    }
    if e.dx == 0. && e.dy == 0. {
        return true;
    }
    stream.duo.clear_hinge_anchor();
    stream.motion.orbit(e.dx.clamp(-size.0 / 4., size.0 / 4.), e.dy.clamp(-size.1 / 4., size.1 / 4.), now_ms());
    stream.wheel_until = Some(Instant::now() + WHEEL_IDLE);
    tx.wake_after(Duration::ZERO);
    tx.wake_after(WHEEL_IDLE);
    true
}

fn pinch_3d(s: &mut App, e: rune::MagnifyEvent, size: (f32, f32), tx: &mut Tx) -> bool {
    let Some(scene) = scene_3d(s).filter(|scene| scene.panel != 0) else { return false };
    let Some(stream) = s.ui.panel.device.stream.as_mut() else { return false };
    let now = now_ms();
    if e.phase == rune::GesturePhase::Ended {
        if !stream.duo.pinching() { return false; }
        stream.duo.end_pinch();
        tx.wake_after(Duration::ZERO);
        return true;
    }
    if !stream.duo.pinching() {
        let camera = scene.camera(size.0 / size.1);
        if !model::on_hinge_leaf(&scene.model, &scene.parts, &scene.world, &camera, e.x / size.0, e.y / size.1) {
            return true;
        }
        let Some(screen) = screen_state(stream) else { return true };
        if let Some(Grab::Touch(u, v)) = stream.grab.take() {
            if let Some(input) = &stream.input {
                input.touch_raw("end", u, v);
            }
            stream.motion.hold(false, now, &|q| q);
        }
        stream.wheel_until = None;
        stream.motion.set_pose(stream.motion.rotation, now, true);
        stream.duo.begin_pinch(&screen, now, e.phase == rune::GesturePhase::Began);
    }
    if e.delta.is_finite() && e.delta > -1.
        && let Some((angle, correction)) = stream.duo.pinch(e.delta.ln_1p(), now)
    {
        let rotation = motion::mul(stream.motion.rotation, correction);
        stream.motion.set_pose(rotation, now, true);
        if let Some(input) = &stream.input { input.duo(json!({"control":"angle", "value":angle})); }
    }
    tx.wake_after(Duration::ZERO);
    true
}

/// Steps the phone's motion and the fold's turn, and lets go of an idle wheel turn, asking for
/// frames only while something moves.
fn step_3d(stream: &mut Stream, tx: &mut Tx) -> bool {
    let now = Instant::now();
    let frame_time = now_ms();
    if let Some(until) = stream.duo.pinch_until() {
        if frame_time >= until { stream.duo.end_pinch(); }
        else { tx.wake_after(Duration::from_secs_f64((until - frame_time) / 1000.)); }
    }
    match stream.wheel_until {
        Some(until) if now >= until => {
            stream.wheel_until = None;
            choosing(stream, |m, choose| m.drag_active(false, now_ms(), choose));
        }
        Some(until) => tx.wake_after(until - now),
        None => {}
    }
    let mut moved = false;
    if let Some(screen) = screen_state(stream).filter(|s| s.supports_hinge) {
        let model = stream.phone.as_ref().map(|(_, m)| m.clone()).filter(|m| m.hinge.is_some());
        let snaps = |panel, angle| model.as_ref().map_or(vec![], |m| duo::snaps(&duo::rest_frames(m, angle, panel), panel));
        if let Some((pose, at_once)) = stream.duo.screen(&screen, stream.motion.rotation, &snaps) {
            stream.motion.set_pose(pose, now_ms(), at_once);
        }
        if stream.duo.expire(now_ms())
            && let Some(snap) = duo::nearest(stream.motion.rotation, &duo_snaps(stream, false))
        {
            stream.duo.rest_face = snap.face;
            stream.motion.set_pose(snap.rotation, now_ms(), false);
        }
        if let Some(at) = stream.duo.handoff_deadline() {
            tx.wake_after(Duration::from_secs_f64(((at - now_ms()) / 1000.).max(0.)));
        }
        stream.duo.activate(&screen, frame_time);
        let pixels = stream.pixels.clone();
        pixels.read(|w, h, _, rgba| stream.duo.frame_arrived((w, h), rgba, frame_time));
        if let Some(at) = stream.duo.activation_deadline(frame_time) {
            tx.wake_after(Duration::from_secs_f64(((at - frame_time) / 1000.).max(0.)));
        }
        let (error, requested) = stream.input.as_ref().map_or((None, None), |input| {
            let state = input.state.lock().unwrap_or_else(|e| e.into_inner());
            let angle = state.duo.requested().filter(|c| c["control"] == "angle").and_then(|c| c["value"].as_f64()).map(|a| a as f32);
            (state.duo.error.clone(), angle)
        });
        if let Some(holding) = stream.duo.preview(requested) {
            let touching = matches!(stream.grab, Some(Grab::Touch(..)));
            choosing(stream, |m, choose| m.hold(holding || touching, frame_time, choose));
        }
        if stream.duo.control_error(error) {
            stream.duo.end_pinch();
            let active = duo_snaps(stream, false);
            if let Some(snap) = stream.duo.reject(&screen, stream.motion.rotation, &active) {
                stream.motion.set_pose(snap.rotation, frame_time, false);
            }
        }
        let previous_angle = stream.duo.angle;
        moved |= stream.duo.ease(frame_time);
        if let Some(correction) = stream.duo.hinge_correction(previous_angle) {
            let rotation = motion::mul(stream.motion.rotation, correction);
            stream.motion.set_pose(rotation, frame_time, true);
        }
    }
    moved |= if stream.duo.reduced_motion.get() && stream.phone.as_ref().is_some_and(|(_, model)| model.hinge.is_some()) {
        stream.motion.settle()
    } else {
        stream.motion.advance(frame_time)
    };
    let mut framing = false;
    if let Some((_, model)) = &stream.phone && model.hinge.is_some() {
        let touched = matches!(stream.grab, Some(Grab::Touch(..)));
        let (framed, moving) = stream.duo.frame(model, stream.motion.rotation, touched, frame_time);
        moved |= framed;
        framing = moving;
    }
    if stream.motion.needs_frame() || stream.fold_turn.moving() || stream.duo.moving() || framing {
        tx.wake_after(Duration::ZERO);
    }
    moved
}

/// The iPhone Duo's rest views (web `duoViewSnaps`): the shown display's, or with `every`, both
/// displays' while it is half open and the device can be asked to hand off between them.
fn duo_snaps(stream: &Stream, every: bool) -> Vec<duo::Snap> {
    let Some((_, model)) = stream.phone.as_ref().filter(|(_, m)| m.hinge.is_some()) else { return vec![] };
    let Some(screen) = screen_state(stream).filter(|s| s.supports_hinge) else { return vec![] };
    let angle = stream.duo.angle;
    if every && screen.supports_physical && angle > 20. && angle < 180. {
        let mut snaps = duo::snaps(&duo::rest_frames(model, angle, 3), 3);
        snaps.extend(duo::snaps(&duo::rest_frames(model, angle, 1), 1));
        return snaps;
    }
    let panel = duo::panel(&screen);
    duo::snaps(&duo::rest_frames(model, angle, panel), panel)
}

/// Runs `act` on the view's motion with the views a turned device rests in: the Duo's rest views,
/// else a phone upright and facing the camera (the Duo in its presentation), turned at most a
/// third of a half turn. A Duo coming to rest asks the device for the display and rotation shown.
fn choosing(stream: &mut Stream, act: impl FnOnce(&mut motion::Motion, &dyn Fn(motion::Quat) -> motion::Quat)) {
    let snaps = duo_snaps(stream, true);
    let duo = stream.phone.as_ref().is_some_and(|(_, m)| m.hinge.is_some());
    let fallback = [(if duo { stream.duo.presentation } else { motion::IDENTITY }, std::f32::consts::PI / 3.)];
    let chosen = std::cell::Cell::new(None);
    act(&mut stream.motion, &|q| {
        if snaps.is_empty() {
            return motion::nearest_view(q, &fallback).map_or(q, |(_, view)| view);
        }
        let snap = duo::nearest(q, &snaps);
        chosen.set(snap);
        snap.map_or(q, |s| s.rotation)
    });
    if let (Some(snap), Some(screen)) = (chosen.take(), screen_state(stream))
        && let Some(command) = stream.duo.request(&snap, &screen, now_ms())
        && let Some(input) = &stream.input
    {
        input.duo(command);
    }
}

/// The device web's `deviceKeyboard` attaches the Magic Keyboard to.
const KEYBOARD_FOR: &str = "ipad-pro-13-m5";

/// Web's Attach and Detach Magic Keyboard: attaching turns the iPad to landscape right.
fn toggle_keyboard(app: &mut App) {
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return };
    if let (Some(Grab::Touch(u, v)), Some(input)) = (stream.grab.take(), &stream.input) {
        input.touch("end", u, v);
    }
    if !stream.keyboard
        && let Some(input) = &stream.input
        && screen_state(stream).is_none_or(|s| s.orientation != "landscape_right")
    {
        input.orient("landscape_right");
    }
    stream.keyboard ^= true;
}

/// Web's `resetView`: the phone springs upright and facing the camera, and the device goes back
/// to portrait (landscape right with the Magic Keyboard); the Duo springs to its rest view for
/// the rotation shown.
fn restore_3d(app: &mut App) {
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return };
    let duo = stream.phone.as_ref().is_some_and(|(_, m)| m.hinge.is_some());
    stream.wheel_until = None;
    stream.grab = None;
    if duo {
        let (active, screen) = (duo_snaps(stream, false), screen_state(stream));
        let (pose, command) = stream.duo.reset(screen.as_ref(), &active);
        stream.motion.reset(pose, now_ms());
        if let (Some(command), Some(input)) = (command, &stream.input) {
            input.duo(command);
        }
        return;
    }
    stream.motion.reset(motion::IDENTITY, now_ms());
    let rest = if stream.keyboard { "landscape_right" } else { "portrait" };
    if let Some(input) = &stream.input
        && screen_state(stream).is_some_and(|s| s.orientation != rest)
    {
        input.orient(rest);
    }
}

/// The hub connection a readout thread uses: base URL, credentials, the device's host and id, and the wake.
fn hub(app: &App) -> Option<(String, s5_net::Auth, String, String, impl Fn() + Send + 'static)> {
    let net = app.src.net_ref()?;
    let (host, device) = app.ui.panel.device.stream.as_ref()?.key.split_once('\u{0}')?;
    let wake = app.ui.panel.waker.clone();
    Some((net.base_url().to_owned(), net.auth().clone(), host.to_owned(), device.to_owned(), move || {
        if let Some(wake) = &wake {
            wake();
        }
    }))
}

/// Web's `fetchDeviceAxTree` endpoints: serve-sim's helper on iOS, serve-emu on Android.
fn ax_endpoint(android: bool, host: &str, device: &str) -> (String, String) {
    if android {
        ("/api/device-hub/vendor/serve-emu/api/accessibility".into(), format!("device={}&hostId={}", encode(device), encode(host)))
    } else {
        (format!("/api/device-hub/vendor/serve-sim/helper/{}/ax", encode(device)), format!("hostId={}", encode(host)))
    }
}

fn toggle_ax(app: &mut App) {
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return };
    if stream.ax.take().is_some() {
        return;
    }
    let android = stream.android;
    let Some((base, auth, host, device, wake)) = hub(app) else { return };
    let (path, query) = ax_endpoint(android, &host, &device);
    if let Some(stream) = app.ui.panel.device.stream.as_mut() {
        stream.ax = Some(inspect::spawn_ax(base, auth, path, query, android, wake));
    }
}

fn toggle_log(app: &mut App) {
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return };
    if stream.log.take().is_some() {
        return;
    }
    let Some((base, auth, host, device, wake)) = hub(app) else { return };
    let query = format!("device={}&limit={}&hostId={}", encode(&device), inspect::LOG_LIMIT, encode(&host));
    if let Some(stream) = app.ui.panel.device.stream.as_mut() {
        stream.log = Some(inspect::spawn_log(base, auth, "/api/device-hub/vendor/serve-sim/api/event-log/events".into(), query, wake));
    }
}

/// Web `DevicePanel`'s host diagnostics: the detail a ready host reports about discovery.
fn host_diagnostics<'a>(state: &'a Value, host_id: &str) -> Option<&'a str> {
    let host = host(state, host_id)?;
    let status = &state["hostStatuses"][host_id];
    let local = (data::s(host, "kind") == "local").then(|| state["hostStatusDetail"].as_str()).flatten();
    let detail = status["detail"].as_str().or(local)?;
    (status["status"].as_str().or(state["hostStatus"].as_str()) == Some("ready")).then_some(detail)
}

pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let mut changed = setup::poll(app);
    for (id, key, booted) in std::mem::take(&mut app.ui.panel.device.opening) {
        match app.src.net().and_then(|n| n.take_reply(id)) {
            Some(reply) => {
                if let Err(e) = reply {
                    let error = crate::shell::palette::error_message(&e, "Could not open the device.");
                    if app.ui.panel.device.selected.as_ref() == Some(&key) {
                        app.ui.panel.device.error = Some(error);
                    } else {
                        crate::shell::palette::toast_error_brief(app, "Could not open the device.", Some(&error));
                    }
                }
                changed = true;
            }
            None => app.ui.panel.device.opening.push((id, key, booted)),
        }
    }
    if let Some(id) = app.ui.panel.device.listing
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        app.ui.panel.device.listing = None;
        if let Err(e) = reply {
            app.ui.panel.device.error = Some(crate::shell::palette::error_message(&e, "Could not refresh devices."));
        }
        changed = true;
    }
    if let Some((id, surface, thread)) = app.ui.panel.device.powering_off.clone()
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        app.ui.panel.device.powering_off = None;
        match reply {
            Ok(_) if super::context(app).is_some_and(|(current, _)| current == thread) => super::close(app, surface),
            Ok(_) => {},
            Err(e) => app.ui.panel.device.error = Some(crate::shell::palette::error_message(&e, "Could not power off the device.")),
        }
        changed = true;
    }
    if let Some(id) = app.ui.panel.device.stream.as_ref().and_then(|s| s.detail)
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        let stream = app.ui.panel.device.stream.as_mut().expect("the stream holds the request");
        stream.detail = None;
        match reply {
            Ok(detail) => stream.info = Some(detail),
            Err(e) => app.ui.panel.device.error = Some(crate::shell::palette::error_message(&e, "Could not reach the device.")),
        }
        changed = true;
    }
    if let Some(stream) = app.ui.panel.device.stream.as_ref()
        && let Some(failed) = stream.shared.lock().unwrap_or_else(|e| e.into_inner()).capture_failed.take()
    {
        app.ui.panel.device.error = Some(failed);
        changed = true;
    }
    sync_stream(app, tx);
    changed |= sync_phone(app);
    let ready = input_ready(app);
    let fold_hub = hub(app);
    let base = app.src.net_ref().map(|n| n.base_url().to_owned()).unwrap_or_default();
    let wake = app.ui.panel.waker.clone();
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return changed };
    if let Some(id) = stream.ticket
        && let Some(reply) = app.src.net().and_then(|n| n.take_reply(id))
    {
        stream.ticket = None;
        let ticket = reply.ok().and_then(|v| v["ticket"].as_str().map(str::to_owned));
        match (ticket, stream.key.split_once('\u{0}')) {
            (Some(ticket), Some((host, device))) => {
                let mut video = IosVideo {
                    base: base.clone(),
                    host: host.to_owned(),
                    device: device.to_owned(),
                    ticket,
                    fallback: stream.transport == Transport::Avcc { mjpeg: true },
                    webrtc: stream.transport == Transport::WebRtc,
                    feeds: vec![],
                    elected: None,
                    stop: Arc::default(),
                };
                start_video(&mut video, vec![None], (&stream.pixels, &stream.shared, stream.input.as_ref().map(|i| &i.state)), wake.clone());
                stream.video = Some(video);
            }
            _ => stream.shared.lock().unwrap_or_else(|e| e.into_inner()).failed = Some(STREAM_FAILED.into()),
        }
        changed = true;
    }
    // Web `setDuoPanels`/`startDuoVideo`: a Duo's feeds follow its readout.
    let duo_screen = screen_state(stream).filter(|s| s.supports_hinge);
    if let Some(video) = stream.video.as_mut()
        && let Some(screen) = duo_screen
    {
        if duo::reopens(&video.feeds, video.elected, &screen) {
            start_video(video, duo::feeds(&screen), (&stream.pixels, &stream.shared, stream.input.as_ref().map(|i| &i.state)), wake.clone());
        }
        video.elected = screen.screen_id;
    }
    let mut shared = stream.shared.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if gives_up(&shared, stream.started, now) {
        shared.failed = Some(NO_VIDEO.into());
    }
    let mut waiting = 0;
    if let Some(since) = shared.waiting.filter(|_| shared.failed.is_none()) {
        let silent = now.saturating_duration_since(since);
        waiting = 1 + u64::from(silent >= WAIT_NOTICE);
        for at in [WAIT_NOTICE, FIRST_FRAME] {
            if silent < at {
                tx.wake_after(at - silent);
            }
        }
    }
    let seen = shared.frames * 16 + waiting * 4 + u64::from(shared.failed.is_some()) * 2 + u64::from(shared.capturing);
    drop(shared);
    if stream.android
        && ready
        && let Some(hub) = fold_hub
    {
        read_fold(stream, hub);
    }
    let mut feeds = stream.ax.as_ref().map_or(0, |f| f.rev()) + stream.log.as_ref().map_or(0, |f| f.rev()) + stream.fold.lock().unwrap_or_else(|e| e.into_inner()).rev;
    if let Some(input) = &stream.input {
        let mut state = input.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let expired = state.duo.expire(now);
        state.rev += u64::from(expired);
        if let Some(at) = state.duo.deadline() {
            tx.wake_after(at.saturating_duration_since(now));
        }
        if let Some(fold) = state.screen.as_ref().filter(|s| s.supports_hinge).map(input::duo_fold)
            && fold.settled
        {
            stream.duo_vertical = Some(fold.phone_vertical);
        }
        feeds += state.rev;
    }
    changed |= step_3d(stream, tx);
    if feeds != stream.feeds_seen {
        stream.feeds_seen = feeds;
        changed = true;
    }
    if seen != stream.seen {
        stream.seen = seen;
        changed = true;
    }
    changed
}

// Views.

fn centered(lines: Vec<El>) -> El {
    col().grow(1.).min_h(0.).center().gap(8.).padding(24.).children(lines)
}

fn note(label: impl Into<String>, t: &T) -> El {
    text(label.into()).font(theme::TEXT_SM).color(t.c.muted_foreground).wrap().align(rune::Align::Center)
}

fn spinner(t: &T) -> El {
    kit::Spinner::new().size("lg").tone("muted").build(&kit::theme(t))
}

/// Web `DeviceLoadingView`: the device, its host and version, the step's message and a two-step
/// bar (opening the device, then connecting its video), which an error replaces.
fn loading(name: &str, description: &str, opening: bool, message: String, error: bool, extra: Option<El>, t: &T) -> El {
    let badge = col().w(48.).h(48.).radius(12.).center().border(1., t.c.border).fill(t.c.muted.alpha_mul(0.3)).child(icon(&icons::SMARTPHONE, 24.).color(t.c.muted_foreground));
    let mut titles = col().gap(4.).items_center().child(text(name.to_owned()).font(theme::SM_MEDIUM).color(t.c.foreground).wrap().align(rune::Align::Center));
    if !description.is_empty() {
        titles = titles.child(note(description, t).font(theme::TEXT_XS));
    }
    let mut status = row().gap(8.).center_y();
    if !error {
        status = status.child(kit::Spinner::new().size("xs").tone("muted").build(&kit::theme(t)));
    }
    let status = status.child(text(message).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap().align(rune::Align::Center).shrink());
    let mut card = col().max_w(384.).gap(12.).items_center().child(badge).child(titles).child(status).children(extra);
    if !error {
        let segment = |done: bool| el().h(4.).grow(1.).radius(999.).fill(if done { t.c.foreground.alpha_mul(0.6) } else { t.c.muted });
        let label = if opening { "Step 1 of 2: open device" } else { "Step 2 of 2: connect video" };
        card = card.child(row().w(96.).gap(4.).role("img").label(label).child(segment(true)).child(segment(!opening)));
    }
    col().grow(1.).min_h(0.).center().px(24.).py(40.).role(if error { "alert" } else { "status" }).child(card)
}

/// Web's loading description: the device's host and OS version.
fn describe(state: &Value, device: &Value) -> String {
    let host = host(state, data::s(device, "hostId")).map_or("Device host", |h| data::s(h, "label"));
    format!("{host} \u{b7} {}", data::s(device, "version"))
}

/// `DeviceStatusPill`-style subtitle: host, OS version, running or stopped.
fn subtitle(state: &Value, device: &Value) -> String {
    let host = host(state, data::s(device, "hostId")).map_or("", |h| data::s(h, "label"));
    let running = if device["booted"] == true { "Running" } else { "Stopped" };
    [host, data::s(device, "version"), running].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// iOS then Android, running devices first, then by name.
fn grouped(state: &Value) -> Vec<(&'static str, Vec<&Value>)> {
    let devices: Vec<&Value> = state["devices"].as_array().into_iter().flatten().collect();
    [("ios", "iOS Simulators"), ("android", "Android Emulators")]
        .into_iter()
        .filter_map(|(platform, title)| {
            let mut list: Vec<&Value> = devices.iter().copied().filter(|d| d["platform"] == platform).collect();
            list.sort_by_key(|d| (d["booted"] != true, data::s(d, "name").to_lowercase()));
            (!list.is_empty()).then_some((title, list))
        })
        .collect()
}

fn header(title: El, actions: Vec<El>) -> El {
    row().h(40.).px(12.).gap(4.).center_y().child(title.grow(1.).shrink().min_w(0.)).children(actions)
}

fn icon_button(label: &'static str, glyph: &'static rune::Icon) -> kit::Button {
    kit::Button::new(label).icon(glyph).variant("ghost-muted").size("icon-xs")
}

fn list(app: &App, state: &Value, t: &T) -> El {
    let refresh_button = icon_button("Refresh devices", &icons::REFRESH_CW).on_press(refresh).build(t).help("Refresh devices");
    let mut actions = vec![refresh_button];
    if let Some((thread, _)) = super::context(app)
        && session(state, &thread, None).is_some()
    {
        actions.insert(0, icon_button("Back to device", &icons::ARROW_RIGHT).on_press(|s: &mut App| s.ui.panel.device.browsing = false).build(t).help("Back to device"));
    }
    let mut body = col().w_full().py(4.);
    for (title, devices) in grouped(state) {
        body = body.child(row().px(12.).pt(12.).pb(4.).child(text(title).font(theme::XS_MEDIUM).color(t.c.muted_foreground)));
        for device in devices {
            let name = data::s(device, "name").to_owned();
            let action = if device["booted"] == true { "Open" } else { "Start" };
            let picked = device.clone();
            body = body.child(
                row()
                    .key(format!("device-{}-{}", data::s(device, "hostId"), data::s(device, "id")))
                    .w_full()
                    .px(12.)
                    .py(6.)
                    .gap(10.)
                    .center_y()
                    .child(icon(&icons::SMARTPHONE, 16.).size(16., 16.).color(t.c.muted_foreground))
                    .child(
                        col()
                            .grow(1.)
                            .shrink()
                            .min_w(0.)
                            .child(text(name.clone()).font(theme::SM_MEDIUM).color(t.c.foreground).single_line().truncate())
                            .child(text(subtitle(state, device)).font(theme::TEXT_XS).color(t.c.muted_foreground).single_line().truncate()),
                    )
                    .child(kit::Button::new(action).variant("outline").size("xs").on_press(move |s: &mut App| open(s, &picked)).build(t).label(format!("Open {name}"))),
            );
        }
    }
    if state["devices"].as_array().is_some_and(|d| !d.is_empty()) && !state["devices"].as_array().into_iter().flatten().any(|d| d["platform"] == "android") {
        body = body.child(
            row().px(12.).pt(12.).child(
                text("No Android virtual devices found. Create one in Android Studio's Device Manager, then refresh.").font(theme::TEXT_XS).color(t.c.muted_foreground).wrap(),
            ),
        );
    }
    col()
        .grow(1.)
        .min_h(0.)
        .child(header(text("Devices").font(theme::SM_MEDIUM).color(t.c.foreground), actions))
        .child(el().h(1.).w_full().fill(t.c.border))
        .child(col().grow(1.).min_h(0.).scroll(rune::ScrollSpec { stick_bottom: false }).child(body))
}

/// `size` scaled to fit inside `area`.
fn fit(area: (f32, f32), size: (f32, f32)) -> (f32, f32) {
    let k = (area.0 / size.0).min(area.1 / size.1);
    (size.0 * k, size.1 * k)
}

/// The screen as an element of `w` × `h` points, taking taps, swipes and typing.
fn screen_el(stream: &Stream, (w, h): (f32, f32), key: &str) -> El {
    el().size(w, h)
        .pixels(&stream.pixels)
        .key(key.to_owned())
        .focusable(true)
        .on_drag(move |s: &mut App, d, _| {
            let phase = match d.phase {
                _ if d.cancelled() => "end",
                Phase::Down => "begin",
                Phase::Up => "end",
                _ => "move",
            };
            if let Some(input) = input(s) {
                input.touch(phase, f64::from(d.x / w), f64::from(d.y / h));
            }
        })
        .on_key(|s: &mut App, e, tx| {
            // Web's way out of a surface that takes every key.
            if matches!(e.key, Key::Escape) && e.mods.shift {
                tx.blur();
                return true;
            }
            !e.mods.cmd && !e.mods.ctrl && input(s).is_some_and(|i| i.key(&e.key))
        })
}

/// Web's accessibility overlay: each element's frame over the screen, labeled above.
fn ax_overlay(elements: &[inspect::AxElement], (w, h): (f32, f32), t: &T) -> Vec<El> {
    elements
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let frame = el().key(format!("device-ax-{i}-{}", e.id)).pin(Some(e.x * w), Some(e.y * h), None, None).size(e.width * w, e.height * h).border(1., t.c.info.alpha_mul(0.8)).fill(t.c.info.alpha_mul(0.1));
            if e.label.is_empty() {
                return frame;
            }
            let label = text(e.label.clone()).font(theme::TEXT_3XS).color(rune::Color::WHITE).single_line().truncate().shrink();
            frame.child(row().pin(Some(0.), Some(-14.), None, None).h(14.).max_w((e.width * w).max(24.)).px(4.).radius(2.).center_y().fill(t.c.info).child(label))
        })
        .collect()
}

/// The screen at its fitted size once the stage is laid out.
fn screen(stream: &Stream, three: bool, stage: Option<(f32, f32)>, name: &str, t: &T) -> El {
    if three && let Some((w, h)) = stage.map(|(w, h)| (w - 32., h - 32.)).filter(|(w, h)| *w >= 1. && *h >= 1.) {
        let duo = stream.phone.as_ref().is_some_and(|(_, model)| model.hinge.is_some());
        if duo { stream.duo.aspect.set(Some(w / h)); }
        let phone = el()
            .size(w, h)
            .effect(viewport::MARK)
            .key("device-3d")
            .focusable(true)
            .on_drag(move |s: &mut App, d, tx| grab_3d(s, d, (w, h), tx))
            .on_wheel(move |s: &mut App, e, tx| wheel_3d(s, e, (w, h), tx))
            .on_key(|s: &mut App, e, tx| {
                if matches!(e.key, Key::Escape) && e.mods.shift {
                    tx.blur();
                    return true;
                }
                !e.mods.cmd && !e.mods.ctrl && input(s).is_some_and(|i| i.key(&e.key))
            });
        let phone = if duo { phone.on_magnify(move |s: &mut App, e, tx| pinch_3d(s, e, (w, h), tx)) } else { phone };
        return col().key("device-stage").grow(1.).min_h(0.).min_w(0.).padding(16.).center().role("img").label(format!("{name} screen")).child(phone);
    }
    let (iw, ih) = stream.pixels.size();
    let fitted = stage.filter(|_| iw > 0 && ih > 0).map(|(w, h)| fit((w - 32., h - 32.), (iw as f32, ih as f32))).filter(|(w, h)| *w >= 1. && *h >= 1.);
    let elements = stream.ax.as_ref().and_then(|f| f.data.lock().unwrap_or_else(|e| e.into_inner()).clone()).unwrap_or_default();
    let screen = match fitted {
        Some(size) => screen_el(stream, size, "device-screen").children(ax_overlay(&elements, size, t)),
        None => el().w_full().grow(1.).min_h(0.).pixels_fit(&stream.pixels, rune::SurfaceFit::Fit),
    };
    col().key("device-stage").grow(1.).min_h(0.).min_w(0.).padding(16.).center().role("img").label(format!("{name} screen")).child(screen)
}

fn rail_button(label: impl Into<String>, glyph: &'static rune::Icon, disabled: bool, t: &T, f: impl Fn(&mut App) + 'static) -> El {
    let label = label.into();
    kit::Button::new(label.clone()).icon(glyph).variant("ghost").size("icon-sm").disabled(disabled).on_press(f).build(t).help(label)
}

fn press(button: &'static str) -> impl Fn(&mut App) + 'static {
    move |s: &mut App| {
        if let Some(input) = input(s) {
            input.button(button);
        }
    }
}

/// Web's `runsHostCommands`: settings and tools run on the device's own machine, which EAS and
/// Simlock don't expose.
fn runs_host_commands(kind: &str) -> bool {
    matches!(kind, "local" | "ssh")
}

/// A rail menu: `trigger` opens `which`, holding `items`.
fn rail_menu(app: &App, which: Menu, trigger: kit::Button, items: Vec<kit::MenuItem>, t: &T, overlays: &mut Vec<El>) -> El {
    let label = trigger_label(which);
    let trigger = trigger
        .variant("ghost")
        .size("icon-sm")
        .on_press(move |s: &mut App| {
            let menu = &mut s.ui.panel.device.menu;
            *menu = if *menu == Some(which) { None } else { Some(which) };
        })
        .build(t)
        .help(label);
    let mut menu = kit::Menu::new(format!("device-menu-{which:?}"))
        .trigger(trigger)
        .placement(kit::Placement::BottomEnd)
        .width(198.)
        .native(true)
        .open(app.ui.panel.device.menu == Some(which))
        .on_close(|s: &mut App| s.ui.panel.device.menu = None);
    for item in items {
        menu = menu.item(item);
    }
    menu.build(&kit::theme(t), overlays)
}

fn trigger_label(which: Menu) -> &'static str {
    match which {
        Menu::More => "More device actions",
        Menu::TextSize => "Device text size",
        Menu::Rotate => "Rotate device",
    }
}

fn settings(stream: Option<&Stream>) -> Option<&Value> {
    stream.and_then(|s| s.info.as_ref()).map(|v| &v["settings"])
}

/// `device.action` from a menu item, closing the menu.
fn act_item(label: &str, action: Value) -> kit::MenuItem {
    kit::MenuItem::new(label).on_select(move |s: &mut App| {
        s.ui.panel.device.menu = None;
        act(s, action.clone());
    })
}

/// `DeviceControlsRail`: the shown device's buttons, on the stream's right edge.
fn rail(app: &App, stream: Option<&Stream>, name: &str, t: &T, overlays: &mut Vec<El>) -> El {
    let ready = input_ready(app);
    let (streaming, capturing) = stream.map_or((false, false), |s| {
        let shared = s.shared.lock().unwrap_or_else(|e| e.into_inner());
        (shared.frames > 0 && shared.failed.is_none(), shared.capturing)
    });
    let android = stream.is_some_and(|s| s.android);
    let kind = stream.map_or("local", |s| s.kind.as_str());
    let settings = settings(stream);
    let appearance = settings.and_then(|v| v["appearance"].as_str());
    let text_size = settings.and_then(|v| v["textSize"].as_str());
    let next = if appearance == Some("dark") { "light" } else { "dark" };
    let busy = stream.is_none_or(|s| s.detail.is_some());
    let mut pill = col().gap(4.).padding(8.).radius(999.).items_center().fill(t.c.background.alpha_mul(0.8)).border(1., t.c.border.alpha_mul(0.5)).child(rail_button("Home", &icons::HOUSE, !ready, t, press("home")));
    if android {
        pill = pill.child(rail_button("Back", &icons::CHEVRON_LEFT, !ready, t, press("back"))).child(rail_button("Recents", &icons::SQUARE, !ready, t, press("recents")));
        if runs_host_commands(kind) {
            let items = vec![act_item("Portrait", json!({"type": "setOrientation", "value": "portrait"})), act_item("Landscape", json!({"type": "setOrientation", "value": "landscape_left"}))];
            pill = pill.child(rail_menu(app, Menu::Rotate, kit::Button::new("Rotate device").icon(&icons::ROTATE_CCW).disabled(busy), items, t, overlays));
        }
    } else if kind != "simlock" {
        pill = pill.child(rail_button("Rotate device", &icons::ROTATE_CCW, !ready, t, |s| {
            if let Some(input) = input(s) {
                input.rotate();
            }
        }));
    }
    if runs_host_commands(kind) {
        pill = pill.child(el().w(20.).h(1.).fill(t.c.border)).child(rail_button(format!("Switch device to {next} mode"), if appearance == Some("dark") { &icons::SUN } else { &icons::MOON }, busy || appearance.is_none(), t, move |s| {
            act(s, json!({"type": "setAppearance", "value": next}));
        }));
        let sizes = [("small", "Small"), ("default", "Default"), ("large", "Large"), ("extra-large", "Extra large")]
            .into_iter()
            .map(|(value, label)| act_item(label, json!({"type": "setTextSize", "value": value})).radio(true).checked(text_size == Some(value)))
            .collect();
        pill = pill.child(rail_menu(app, Menu::TextSize, kit::Button::new("Device text size").icon(&icons::TYPE).disabled(busy || text_size.is_none()), sizes, t, overlays));
        let open = app.ui.panel.device.tools.is_some();
        pill = pill.child(
            kit::Button::new("Device tools")
                .icon(&icons::SLIDERS_HORIZONTAL)
                .variant(if open { "secondary" } else { "ghost" })
                .size("icon-sm")
                .on_press(|s: &mut App| s.ui.panel.device.tools = if s.ui.panel.device.tools.is_some() { None } else { Some(Tools::default()) })
                .build(t)
                .help("Device tools")
                .checked(open),
        );
    }
    if kind != "simlock" {
        let shot = name.to_owned();
        pill = pill.child(rail_button(if capturing { "Capturing screenshot" } else { "Save screenshot" }, &icons::CAMERA, !streaming || capturing, t, move |s| screenshot(s, &shot)));
    }
    let more = vec![
        kit::MenuItem::new("Float device over chat").icon(&icons::PICTURE_IN_PICTURE_2).on_select(float_device),
        kit::MenuItem::new("Close device panel").icon(&icons::X).on_select(|s: &mut App| {
            s.ui.panel.device.menu = None;
            if let Some(surface) = s.ui.panel.active { super::close(s, surface); }
        }),
        kit::MenuItem::new(if kind == "simlock" { "Return device to the pool" } else { "Power off device" }).icon(&icons::POWER).variant("destructive").disabled(app.ui.panel.device.powering_off.is_some()).on_select(power_off),
    ];
    pill = pill.child(rail_menu(app, Menu::More, kit::Button::new("More device actions").icon(&icons::ELLIPSIS), more, t, overlays));
    if let Some(stream) = stream {
        let (phone, live, reason) = (shows_3d(app, stream), streaming, unavailable_3d(app, stream));
        let three = kit::Button::new("3D view")
            .icon(&icons::BOX)
            .variant(if phone { "secondary" } else { "ghost" })
            .size("icon-sm")
            .disabled(!live || reason.is_some())
            .on_press(|s: &mut App| {
                if let Some(stream) = s.ui.panel.device.stream.as_mut() {
                    stream.flat = false;
                }
            })
            .build(t)
            .help(reason.unwrap_or("3D view"))
            .checked(phone);
        let flat = kit::Button::new("Flat view")
            .icon(&icons::SMARTPHONE)
            .variant(if phone { "ghost" } else { "secondary" })
            .size("icon-sm")
            .disabled(!live)
            .on_press(|s: &mut App| {
                if let Some(stream) = s.ui.panel.device.stream.as_mut() {
                    (stream.flat, stream.grab) = (true, None);
                }
            })
            .build(t)
            .help("Flat view")
            .checked(!phone);
        pill = pill.child(el().w(20.).h(1.).fill(t.c.border)).child(three).child(flat);
        if phone && model::model_id(stream.android, device_name(app, stream)) == Some(KEYBOARD_FOR) {
            let label = if stream.keyboard { "Detach Magic Keyboard" } else { "Attach Magic Keyboard" };
            let keyboard = kit::Button::new(label).icon(&icons::KEYBOARD).variant(if stream.keyboard { "secondary" } else { "ghost" }).size("icon-sm").on_press(toggle_keyboard).build(t).help(label).checked(stream.keyboard);
            pill = pill.child(keyboard);
        }
        if phone {
            pill = pill.child(rail_button("Restore 3D view", &icons::MAXIMIZE, false, t, restore_3d));
        }
    }
    let mut rail = col().key("device-controls").label("Device controls").w(56.).h_full().pr(8.).py(12.).gap(8.).center().child(pill);
    if let Some(stream) = stream {
        rail = if android { rail.children(fold_controls(stream, ready, t)) } else { rail.children(duo_controls(stream, ready, t)) };
    }
    rail
}

fn hinge_group(label: &str, buttons: Vec<El>, t: &T) -> El {
    col().role("group").label(label.to_owned()).gap(4.).padding(4.).radius(999.).items_center().fill(t.c.background.alpha_mul(0.8)).border(1., t.c.border.alpha_mul(0.5)).children(buttons)
}

fn hinge_button(label: &str, glyph: &'static rune::Icon, pressed: bool, disabled: bool, t: &T, f: impl Fn(&mut App) + 'static) -> El {
    kit::Button::new(label.to_owned()).icon(glyph).variant(if pressed { "secondary" } else { "ghost" }).size("icon").disabled(disabled).on_press(f).build(t).help(label.to_owned()).checked(pressed)
}

/// Web's "!" beside hinge controls whose last command failed.
fn hinge_error(error: Option<String>, t: &T) -> Option<El> {
    error.map(|e| text("!").font(theme::TEXT_XS).color(t.c.destructive).role("alert").label(e.clone()).focusable(true).help(e))
}

/// `DeviceAndroidFoldControls`, once serve-emu says the emulator folds.
fn fold_controls(stream: &Stream, enabled: bool, t: &T) -> Vec<El> {
    let fold = stream.fold.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = fold.state.as_ref().filter(|f| f.supported) else { return vec![] };
    let posture = state.posture.as_deref();
    let disabled = fold.pending || !enabled;
    let buttons = vec![
        hinge_button("Fold device", &CLOSED, posture == Some("closed"), disabled, t, |s| change_fold(s, "closed")),
        hinge_button("Unfold device", &OPEN, posture == Some("opened"), disabled, t, |s| change_fold(s, "opened")),
    ];
    let angle = fold.angle.map(|a| text(format!("{}\u{b0}", a.round())).font(theme::TEXT_3XS).color(t.c.muted_foreground).label(format!("Hinge at {} degrees", a.round())));
    let group = col().label("Android fold controls").gap(4.).items_center().child(hinge_group("Fold posture", buttons, t)).children(angle).children(hinge_error(fold.error.clone(), t));
    vec![group]
}

fn duo_send(command: Value) -> impl Fn(&mut App) + 'static {
    move |s: &mut App| {
        if let Some(input) = input(s) {
            input.duo(command.clone());
        }
    }
}

/// `DeviceDuoControls`: an iPhone Duo's fold shapes and stands.
fn duo_controls(stream: &Stream, enabled: bool, t: &T) -> Vec<El> {
    let Some(input) = &stream.input else { return vec![] };
    let state = input.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(screen) = state.screen.as_ref().filter(|s| s.supports_hinge) else { return vec![] };
    let fold = input::duo_fold(screen);
    let settled_vertical = stream.duo_vertical.unwrap_or(fold.phone_vertical);
    let stand_vertical = stream.stand_vertical.unwrap_or(settled_vertical);
    let vertical = if fold.stand { stand_vertical } else { settled_vertical };
    // Only one command waits behind the one in flight, so a fold waits for a stand's rotation.
    let waits = state.duo.pending() && (fold.stand || state.duo.requested().is_some_and(|c| c["control"] == "pose"));
    let folds = [("closed", 0, "Closed", &CLOSED, &CLOSED_ROTATED), ("half", 90, if vertical { "Book" } else { "Laptop" }, &BOOK, &BOOK_ROTATED), ("open", 180, "Open", &OPEN, &OPEN_ROTATED)]
        .into_iter()
        .map(|(id, angle, label, upright, flat)| {
            let hold = fold.stand.then(|| json!({"control": "orientation", "value": input::duo_hold(stand_vertical, screen.screen_id)}));
            hinge_button(label, if vertical { upright } else { flat }, !fold.stand && fold.fold == id, !enabled || waits, t, move |s| {
                if let Some(hold) = &hold {
                    duo_send(hold.clone())(s);
                }
                duo_send(json!({"control": "angle", "value": angle}))(s);
            })
        })
        .collect();
    let stands = [("laptop", "Laptop stand", &LAPTOP), ("tent", "Tent stand", &TENT)]
        .into_iter()
        .map(|(id, label, glyph)| {
            let stand = fold.stand;
            hinge_button(label, glyph, screen.hinge_pose.as_deref() == Some(id), !enabled, t, move |s| {
                if !stand && let Some(stream) = s.ui.panel.device.stream.as_mut() {
                    stream.stand_vertical = Some(settled_vertical);
                }
                duo_send(json!({"control": "pose", "value": id}))(s);
            })
        })
        .collect();
    let group = col().label("iPhone Duo stands").gap(8.).items_center().child(hinge_group("Fold shape", folds, t)).child(hinge_group("Device stance", stands, t)).children(hinge_error(state.duo.error.clone(), t));
    vec![group]
}

/// Web's `floatActive`: the device moves over the chat and the right panel closes.
fn float_device(app: &mut App) {
    let Some(key) = app.ui.panel.device.stream.as_ref().map(|s| s.key.clone()) else { return };
    app.ui.panel.device.menu = None;
    app.ui.panel.device.float = Some(Float { key, frame: None, start: None, area: [0.; 4] });
    app.ui.shell.panel_open = false;
}

fn dock_float(app: &mut App) {
    if let Some(float) = app.ui.panel.device.float.take() {
        if let Some((host, device)) = float.key.split_once('\u{0}') {
            let name = state(app).and_then(|state| state["devices"].as_array())
                .and_then(|devices| devices.iter().find(|row| row["id"] == device && row["hostId"] == host))
                .map(|row| data::s(row, "name").to_owned()).unwrap_or_default();
            super::tabs::open(app, super::tabs::Target::Device { host: host.into(), device: device.into(), name, title: None });
        }
    }
}

fn float_gesture(s: &mut App, d: &rune::Drag, dir: (i8, i8), aspect: f32) {
    let Some(float) = s.ui.panel.device.float.as_mut() else { return };
    let container = (float.area[2], float.area[3]);
    let start = match (d.phase, float.start) {
        (Phase::Down, _) | (_, None) => {
            let start = super::preview::pip_frame(float.frame, aspect, container);
            float.start = Some(start);
            start
        }
        (_, Some(start)) => start,
    };
    let [x, y, w, _] = if dir == (0, 0) {
        let (x, y) = super::preview::pip_clamp((start[0] + d.dx, start[1] + d.dy), (start[2], start[3]), container);
        [x, y, start[2], start[3]]
    } else {
        super::preview::pip_resize(start, dir, (d.dx, d.dy), aspect, container)
    };
    float.frame = Some([x, y, w]);
    if matches!(d.phase, Phase::Up) {
        float.start = None;
    }
}

/// The device floating over the chat, as the browser's mini player.
pub fn float(app: &App, t: &T, out: &mut Vec<El>) {
    let ui = &app.ui.panel.device;
    let Some(float) = &ui.float else { return };
    let Some(stream) = ui.stream.as_ref().filter(|s| s.key == float.key) else { return };
    let (iw, ih) = stream.pixels.size();
    let aspect = if iw > 0 && ih > 0 { iw as f32 / ih as f32 } else { 9. / 19.5 };
    let right = if app.ui.shell.panel_open { app.ui.panel.width + 1. } else { 0. };
    let area = el()
        .key("device-float-area")
        .transition(rune::Transition::none())
        .pin(Some(0.), Some(theme::layout::TOPBAR_H), Some(right), Some(0.))
        .on_layout(|s: &mut App, r| {
            if let Some(float) = s.ui.panel.device.float.as_mut() {
                float.area = r;
            }
        });
    let container = (float.area[2], float.area[3]);
    if container.0 < 1. || container.1 < 1. {
        out.push(area);
        return;
    }
    let [x, y, w, h] = super::preview::pip_frame(float.frame, aspect, container);
    let action = |label: &'static str, glyph: &'static rune::Icon| kit::Button::new(label).icon(glyph).variant("ghost").size("icon-xs");
    let pill = row()
        .pin(None, Some(6.), Some(6.), None)
        .h(32.)
        .padding(3.)
        .gap(2.)
        .center_y()
        .radius(8.)
        .border(1., t.c.border.alpha_mul(0.8))
        .fill(t.c.popover.alpha_mul(0.92))
        .group_opacity(0., 1.)
        .cursor(rune::Cursor::Grab)
        .on_drag(move |s: &mut App, d, _| float_gesture(s, d, (0, 0), aspect))
        .child(action("Open device in right panel", &icons::PANEL_RIGHT).on_press(dock_float).build(t).help("Open device in right panel"))
        .child(action("Close floating device", &icons::X).on_press(|s: &mut App| s.ui.panel.device.float = None).build(t).help("Close floating device"));
    let corners = [(-1i8, -1i8), (1, -1), (-1, 1), (1, 1)].map(|(dx, dy)| {
        let (l, r) = if dx < 0 { (Some(-8.), None) } else { (None, Some(-8.)) };
        let (top, b) = if dy < 0 { (Some(-8.), None) } else { (None, Some(-8.)) };
        el().pin(l, top, r, b).size(16., 16.).cursor(rune::Cursor::Move).key(format!("device-float-resize-{dx}-{dy}")).on_drag(move |s: &mut App, d, _| float_gesture(s, d, (dx, dy), aspect))
    });
    let frame = el()
        .key("device-float")
        .pin(Some(x), Some(y), None, None)
        .size(w, h)
        .hover_group()
        .role("region")
        .label("Floating device")
        .child(el().size(w, h).radius(12.).clip_rounded(12.).fill(t.c.background).border(1., t.c.border.alpha_mul(0.8)).child(screen_el(stream, (w, h), "device-float-screen")))
        .children(corners)
        .child(pill);
    out.push(area.child(crate::kit::motion::popup(frame)));
}

fn tool_section(title: &str, children: Vec<El>, t: &T) -> El {
    col().w_full().gap(8.).px(12.).py(10.).child(text(title.to_owned()).font(theme::XS_MEDIUM).color(t.c.muted_foreground)).children(children)
}

fn tool_row(label: &str, control: El, t: &T) -> El {
    // The label keeps its width; the control gives way.
    row().w_full().gap(8.).center_y().child(text(label.to_owned()).font(theme::TEXT_XS).color(t.c.foreground).single_line()).child(el().grow(1.)).child(control.shrink())
}

/// Chips for one setting: the current value pressed, each sending `action(value)`.
fn chips(options: &[(&'static str, &'static str)], current: Option<&str>, disabled: bool, t: &T, action: fn(&str) -> Value) -> El {
    row().flex_wrap().gap(4.).children(options.iter().map(|&(value, label)| {
        kit::Button::new(label)
            .variant(if current == Some(value) { "secondary" } else { "outline" })
            .size("xs")
            .disabled(disabled)
            .on_press(move |s: &mut App| act(s, action(value)))
            .build(t)
            .checked(current == Some(value))
    }))
}

fn tool_switch(label: &'static str, setting: &'static str, settings: Option<&Value>, disabled: bool, t: &T) -> El {
    let on = settings.and_then(|v| v[setting].as_bool());
    let switch = kit::Switch::new(on == Some(true))
        .label(label)
        .hide_label()
        .disabled(disabled || on.is_none())
        .on_toggle(move |s: &mut App| act(s, json!({"type": "setToggle", "setting": setting, "value": on != Some(true)})))
        .build(&kit::theme(t));
    tool_row(label, switch, t)
}

fn tools_edit<'a>(s: &'a mut App, f: fn(&mut Tools) -> &mut TextEdit) -> &'a mut TextEdit {
    f(s.ui.panel.device.tools.get_or_insert_with(Tools::default))
}

/// A field with its button; Enter or the button sends `submit(text)` when the field isn't empty.
fn tool_field(field: fn(&mut Tools) -> &mut TextEdit, edit: &TextEdit, placeholder: &str, button: &'static str, disabled: bool, t: &T, submit: fn(&str) -> Option<Value>) -> El {
    let send = move |s: &mut App| {
        let text = tools_edit(s, field).text.trim().to_owned();
        if let Some(action) = submit(&text).filter(|_| !text.is_empty()) {
            act(s, action);
        }
    };
    let input = kit::Input::new(edit).placeholder(placeholder).size("sm").disabled(disabled).on_edit(move |s: &mut App| tools_edit(s, field)).on_submit(move |s: &mut App, _: &mut Tx| send(s)).build(t);
    row().w_full().gap(6.).center_y().child(input.grow(1.).min_w(0.)).child(kit::Button::new(button).variant("outline").size("xs").disabled(disabled).on_press(send).build(t))
}

const IOS_PERMISSIONS: [(&str, &str); 11] = [
    ("camera", "Camera"),
    ("microphone", "Microphone"),
    ("photos", "Photos"),
    ("contacts", "Contacts"),
    ("calendar", "Calendar"),
    ("reminders", "Reminders"),
    ("location", "Location"),
    ("notifications", "Notifications"),
    ("motion", "Motion"),
    ("media-library", "Media library"),
    ("faceid", "Face ID"),
];
const ANDROID_PERMISSIONS: [(&str, &str); 8] = [
    ("camera", "Camera"),
    ("microphone", "Microphone"),
    ("photos", "Photos"),
    ("contacts", "Contacts"),
    ("calendar", "Calendar"),
    ("location", "Location"),
    ("notifications", "Notifications"),
    ("motion", "Physical activity"),
];
const TEXT_SIZES: [(&str, &str); 4] = [("small", "Small"), ("default", "Default"), ("large", "Large"), ("extra-large", "Extra large")];
const COLOR_FILTERS: [(&str, &str); 5] = [("none", "None"), ("grayscale", "Grayscale"), ("red-green", "Red / green (protanopia)"), ("green-red", "Green / red (deuteranopia)"), ("blue-yellow", "Blue / yellow (tritanopia)")];
const ORIENTATIONS: [(&str, &str); 4] = [("portrait", "Portrait"), ("landscape_left", "Landscape left"), ("portrait_upside_down", "Upside down"), ("landscape_right", "Landscape right")];
const LOCATION_PRESETS: [(&str, f64, f64); 5] = [("San Francisco", 37.7749, -122.4194), ("New York", 40.7128, -74.006), ("London", 51.5074, -0.1278), ("Stockholm", 59.3293, 18.0686), ("Tokyo", 35.6762, 139.6503)];

/// The permissions each platform's tool can set, and the one picked (an index kept across a
/// platform switch, so it clamps).
fn permissions(android: bool) -> &'static [(&'static str, &'static str)] {
    if android { &ANDROID_PERMISSIONS } else { &IOS_PERMISSIONS }
}

fn permission(android: bool, picked: usize) -> &'static str {
    let list = permissions(android);
    list[picked.min(list.len() - 1)].0
}

/// Web `LocationSection`'s `valid`: both fields set and in range.
fn location_input(latitude: &str, longitude: &str) -> Option<(f64, f64)> {
    let (latitude, longitude) = (latitude.trim().parse::<f64>().ok()?, longitude.trim().parse::<f64>().ok()?);
    (latitude.abs() <= 90. && longitude.abs() <= 180.).then_some((latitude, longitude))
}

/// Web's `ChoiceSelect`: `(label, placeholder)` names it and shows when no option is current;
/// choosing the current option sends nothing.
#[allow(clippy::too_many_arguments)]
fn tool_select(tools: &Tools, (label, placeholder): (&'static str, &str), options: &[(&str, &str)], current: Option<&str>, disabled: bool, t: &T, layers: &mut Vec<El>, choose: impl Fn(&mut App, &str) + Clone + 'static) -> El {
    let values: Vec<&str> = options.iter().map(|o| o.0).collect();
    let mut select = kit::Select::new(format!("device-tool-{label}"), &values)
        .current(current)
        .placeholder(placeholder)
        .label(label)
        .size("xs")
        .width(if label == "Location preset" { 128. } else { 160. })
        .open(tools.select == Some(label) && !disabled)
        .disabled(disabled);
    if label != "Location preset" {
        select = select.align_end();
    }
    for &(value, name) in options {
        select = select.option_name(value, name);
    }
    let current = current.map(str::to_owned);
    select
        .on_toggle(move |s: &mut App| {
            let tools = s.ui.panel.device.tools.get_or_insert_with(Tools::default);
            tools.select = if tools.select == Some(label) { None } else { Some(label) };
        })
        .on_close(|s: &mut App| {
            if let Some(tools) = s.ui.panel.device.tools.as_mut() {
                tools.select = None;
            }
        })
        .on_choose(move |s: &mut App, value: &str, _: &mut Tx| {
            if let Some(tools) = s.ui.panel.device.tools.as_mut() {
                tools.select = None;
            }
            if current.as_deref() != Some(value) {
                choose(s, value);
            }
        })
        .build(&kit::theme(t), layers)
}

/// Web `EventLogSection`: collapsed by default; the log streams only while it is open.
fn event_log(stream: Option<&Stream>, t: &T) -> El {
    let log = stream.and_then(|s| s.log.as_ref());
    let trigger = row()
        .key("device-event-log")
        .w_full()
        .px(12.)
        .py(10.)
        .gap(6.)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label("Event log")
        .checked(log.is_some())
        .on_press(toggle_log)
        .child(text("Event log").font(theme::XS_MEDIUM).color(t.c.muted_foreground))
        .child(el().grow(1.))
        .child(icon(if log.is_some() { &icons::CHEVRON_UP } else { &icons::CHEVRON_DOWN }, 14.).color(t.c.muted_foreground));
    let Some(log) = log else { return col().w_full().child(el().h(1.).w_full().fill(t.c.border)).child(trigger) };
    let entries = log.data.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let style = theme::mono(theme::TEXT_2XS);
    let rows: Vec<El> = if entries.is_empty() {
        vec![text("No events yet.").font(style).color(t.c.muted_foreground)]
    } else {
        entries
            .iter()
            .map(|e| {
                row().key(format!("device-event-{}", e.id)).w_full().gap(8.).child(text(inspect::log_time(&e.timestamp).to_owned()).font(style).color(t.c.muted_foreground)).child(text(e.summary.clone()).font(style).color(t.c.foreground).single_line().truncate().shrink())
            })
            .collect()
    };
    col()
        .w_full()
        .child(el().h(1.).w_full().fill(t.c.border))
        .child(trigger)
        .child(col().key("device-event-log-entries").w_full().max_h(256.).px(12.).pb(8.).gap(2.).scroll(rune::ScrollSpec { stick_bottom: true }).children(rows))
}

/// `DeviceToolsPanel`: host diagnostics, the app, the device's settings, accessibility,
/// location, permissions, push and the event log.
fn tools_panel(stream: Option<&Stream>, tools: &Tools, diagnostics: Option<&str>, hub_ready: bool, t: &T, layers: &mut Vec<El>) -> El {
    let android = stream.is_some_and(|s| s.android);
    let settings = settings(stream);
    let disabled = stream.is_none_or(|s| s.detail.is_some() || s.info.is_none());
    let foreground = stream.and_then(|s| s.info.as_ref()).map(|v| &v["foregroundApp"]).filter(|v| v.is_object());
    let foreground_id = foreground.map_or("-", |fg| data::s(fg, "id"));
    let mut app = vec![tool_row("Foreground", text(foreground_id.to_owned()).font(theme::mono(theme::TEXT_XS)).color(t.c.foreground).single_line().truncate(), t)];
    if let Some(fg) = foreground {
        let id = data::s(fg, "id").to_owned();
        let (quit, relaunch) = (id.clone(), id);
        app.push(
            row()
                .gap(6.)
                .child(kit::Button::new("Terminate").variant("outline").size("xs").disabled(disabled).on_press(move |s: &mut App| act(s, json!({"type": "terminateApp", "appId": quit}))).build(t))
                .child(kit::Button::new("Relaunch").variant("outline").size("xs").disabled(disabled).on_press(move |s: &mut App| act(s, json!({"type": "launchApp", "appId": relaunch}))).build(t)),
        );
    }
    app.push(tool_field(|t| &mut t.url, &tools.url, "https://… or myapp://", "Open", disabled, t, |url| Some(json!({"type": "openUrl", "url": url}))));
    app.push(tool_field(|t| &mut t.app, &tools.app, if android { "Package name to launch" } else { "Bundle ID to launch" }, "Launch", disabled, t, |id| Some(json!({"type": "launchApp", "appId": id}))));

    let appearance = settings.and_then(|v| v["appearance"].as_str());
    let mut device = vec![
        tool_row("Appearance", chips(&[("light", "Light"), ("dark", "Dark")], appearance, disabled, t, |v| json!({"type": "setAppearance", "value": v})), t),
        tool_row("Text size", tool_select(tools, ("Text size", "Unknown"), &TEXT_SIZES, settings.and_then(|v| v["textSize"].as_str()), disabled, t, layers, |s, v| act(s, json!({"type": "setTextSize", "value": v}))), t),
    ];
    if android {
        device.push(tool_row("Orientation", tool_select(tools, ("Orientation", "Rotate to\u{2026}"), &ORIENTATIONS, None, disabled, t, layers, |s, v| act(s, json!({"type": "setOrientation", "value": v}))), t));
        device.push(tool_switch("Reduce Motion", "reduceMotion", settings, disabled, t));
        device.push(tool_switch("Network", "networkEnabled", settings, disabled, t));
    } else {
        let glass = settings.and_then(|v| v["liquidGlass"].as_str());
        device.push(tool_row("Liquid Glass", chips(&[("clear", "Clear"), ("tinted", "Tinted")], glass, disabled || glass.is_none(), t, |v| json!({"type": "setLiquidGlass", "value": v})), t));
        device.push(tool_row("Color filter", tool_select(tools, ("Color filter", "Unknown"), &COLOR_FILTERS, settings.and_then(|v| v["colorFilter"].as_str()), disabled, t, layers, |s, v| act(s, json!({"type": "setColorFilter", "value": v}))), t));
        for (label, setting) in [("Reduce Motion", "reduceMotion"), ("Increase Contrast", "increaseContrast"), ("Reduce Transparency", "reduceTransparency"), ("Show Borders", "showBorders"), ("VoiceOver", "voiceOver")] {
            device.push(tool_switch(label, setting, settings, disabled, t));
        }
    }

    let typed = location_input(&tools.latitude.text, &tools.longitude.text);
    let set_location = |s: &mut App| {
        let typed = s.ui.panel.device.tools.as_ref().and_then(|tools| location_input(&tools.latitude.text, &tools.longitude.text));
        if let Some((latitude, longitude)) = typed {
            act(s, json!({"type": "setLocation", "latitude": latitude, "longitude": longitude}));
        }
    };
    let preset_names: Vec<(&str, &str)> = LOCATION_PRESETS.iter().map(|&(name, ..)| (name, name)).collect();
    let preset = tool_select(tools, ("Location preset", "Preset\u{2026}"), &preset_names, None, disabled, t, layers, |s, name| {
        let Some(&(_, latitude, longitude)) = LOCATION_PRESETS.iter().find(|p| p.0 == name) else { return };
        let tools = s.ui.panel.device.tools.get_or_insert_with(Tools::default);
        (tools.latitude, tools.longitude) = (TextEdit::new(latitude.to_string()), TextEdit::new(longitude.to_string()));
        act(s, json!({"type": "setLocation", "latitude": latitude, "longitude": longitude}));
    });
    let mut actions = row().w_full().flex_wrap().gap(6.).center_y().child(preset).child(kit::Button::new("Set").variant("outline").size("xs").disabled(disabled || typed.is_none()).on_press(set_location).build(t));
    if !android {
        actions = actions.child(kit::Button::new("Clear").variant("ghost").size("xs").disabled(disabled).on_press(|s: &mut App| {
            let tools = s.ui.panel.device.tools.get_or_insert_with(Tools::default);
            (tools.latitude, tools.longitude) = (TextEdit::default(), TextEdit::default());
            act(s, json!({"type": "clearLocation"}));
        }).build(t));
    }
    let location = vec![
        row()
            .w_full()
            .gap(6.)
            .child(kit::Input::new(&tools.latitude).placeholder("Latitude").size("sm").font("mono").disabled(disabled).on_edit(|s: &mut App| tools_edit(s, |t| &mut t.latitude)).build(t).grow(1.).min_w(0.))
            .child(kit::Input::new(&tools.longitude).placeholder("Longitude").size("sm").font("mono").disabled(disabled).on_edit(|s: &mut App| tools_edit(s, |t| &mut t.longitude)).build(t).grow(1.).min_w(0.)),
        actions,
    ];

    let default_app = foreground.map_or("", |fg| data::s(fg, "id"));
    let resolved = !tools.permission_app.text.trim().is_empty() || !default_app.is_empty();
    let decide = move |decision: &'static str| {
        move |s: &mut App| {
            let Some(tools) = s.ui.panel.device.tools.as_ref() else { return };
            let typed = tools.permission_app.text.trim().to_owned();
            let fallback = s.ui.panel.device.stream.as_ref().and_then(|s| s.info.as_ref()).and_then(|v| v["foregroundApp"]["id"].as_str()).unwrap_or_default().to_owned();
            let app_id = if typed.is_empty() { fallback } else { typed };
            let permission = permission(android, tools.permission);
            if !app_id.is_empty() {
                act(s, json!({"type": "setPermission", "appId": app_id, "permission": permission, "decision": decision}));
            }
        }
    };
    let choose_permission = move |s: &mut App, value: &str| {
        if let Some(i) = permissions(android).iter().position(|p| p.0 == value) {
            s.ui.panel.device.tools.get_or_insert_with(Tools::default).permission = i;
        }
    };
    let mut decisions = row()
        .w_full()
        .flex_wrap()
        .gap(6.)
        .center_y()
        .child(tool_select(tools, ("Permission", "Unknown"), permissions(android), Some(permission(android, tools.permission)), disabled, t, layers, choose_permission))
        .child(kit::Button::new("Grant").variant("outline").size("xs").disabled(disabled || !resolved).on_press(decide("grant")).build(t))
        .child(kit::Button::new("Revoke").variant("outline").size("xs").disabled(disabled || !resolved).on_press(decide("revoke")).build(t));
    // simctl resets a permission; adb has no such verb.
    if !android {
        decisions = decisions.child(kit::Button::new("Reset").variant("ghost").size("xs").disabled(disabled || !resolved).on_press(decide("reset")).build(t));
    }
    let permissions = vec![
        kit::Input::new(&tools.permission_app).placeholder(if default_app.is_empty() { "App ID" } else { default_app }).size("sm").font("mono").disabled(disabled).on_edit(|s: &mut App| tools_edit(s, |t| &mut t.permission_app)).build(t),
        decisions,
    ];

    let overlay = kit::Switch::new(stream.is_some_and(|s| s.ax.is_some()))
        .label("Overlay element frames")
        .hide_label()
        .disabled(!hub_ready)
        .on_toggle(toggle_ax)
        .build(&kit::theme(t));
    let mut body = col().w_full();
    if stream.is_none_or(|s| s.info.is_none()) {
        body = body.child(row().w_full().px(12.).py(12.).gap(8.).center_y().child(kit::Spinner::new().size("sm").tone("muted").build(&kit::theme(t))).child(text("Reading device settings\u{2026}").font(theme::TEXT_XS).color(t.c.muted_foreground)));
    }
    if let Some(detail) = diagnostics {
        body = body.child(tool_section("Host diagnostics", vec![text(detail.to_owned()).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap()], t));
    }
    body = body
        .child(tool_section("App", app, t))
        .child(tool_section(if android { "Emulator" } else { "Simulator" }, device, t))
        .child(tool_section("Accessibility", vec![tool_row("Overlay element frames", overlay, t)], t))
        .child(tool_section("Location", location, t))
        .child(tool_section("Permissions", permissions, t));
    if !android {
        let push_disabled = disabled || foreground.is_none();
        // Web's `SubmitRow`; the server reads a plain string payload as the alert.
        let send = |s: &mut App| {
            let alert = s.ui.panel.device.tools.as_ref().map(|t| t.push.text.trim().to_owned()).unwrap_or_default();
            let app = s.ui.panel.device.stream.as_ref().and_then(|s| s.info.as_ref()).and_then(|v| v["foregroundApp"]["id"].as_str()).map(str::to_owned);
            if let Some(app) = app.filter(|_| !alert.is_empty()) {
                act(s, json!({"type": "sendPush", "appId": app, "payload": alert}));
            }
        };
        let input = kit::Input::new(&tools.push).placeholder("Alert text").size("sm").disabled(push_disabled).on_edit(|s: &mut App| tools_edit(s, |t| &mut t.push)).on_submit(move |s: &mut App, _: &mut Tx| send(s)).build(t);
        let mut push = vec![row().w_full().gap(6.).center_y().child(input.grow(1.).min_w(0.)).child(kit::Button::new("Send").variant("outline").size("xs").disabled(push_disabled).on_press(send).build(t))];
        if foreground.is_none() {
            push.push(text("Open an app first.").font(theme::TEXT_XS).color(t.c.muted_foreground));
        }
        body = body.child(tool_section("Push notification", push, t));
        // Web streams serve-sim's log; serve-emu has none.
        if hub_ready {
            body = body.child(event_log(stream, t));
        }
    }
    let close = kit::Button::new("Close tools").icon(&icons::X).variant("ghost-muted").size("icon-xs").on_press(|s: &mut App| s.ui.panel.device.tools = None).build(t).help("Close tools");
    col()
        .key("device-tools")
        .role("region")
        .label("Device tools")
        .w(288.)
        .h_full()
        .min_h(0.)
        .border(1., t.c.border)
        .child(header(text("Device tools").font(theme::SM_MEDIUM).color(t.c.foreground), vec![close]))
        .child(el().h(1.).w_full().fill(t.c.border))
        .child(col().grow(1.).min_h(0.).scroll(rune::ScrollSpec { stick_bottom: tools.to_end }).child(body))
}

fn stream_view(app: &App, state: &Value, session: &Value, t: &T, stage: Option<(f32, f32)>, overlays: &mut Vec<El>) -> El {
    let device = state["devices"].as_array().into_iter().flatten().find(|d| d["id"] == session["deviceId"] && d["hostId"] == session["hostId"]);
    let name = device.map_or_else(|| data::s(session, "deviceId").to_owned(), |d| data::s(d, "name").to_owned());
    let back = icon_button("Back to devices", &icons::ARROW_LEFT).on_press(|s: &mut App| super::activate(s, super::Surface::Device)).build(t).help("Back to devices");
    let reconnect = icon_button("Reconnect", &icons::REFRESH_CW).on_press(|s: &mut App| s.ui.panel.device.stream = None).build(t).help("Reconnect");
    let title = text(name.clone()).font(theme::SM_MEDIUM).color(t.c.foreground).single_line().truncate();
    let top = header(row().gap(4.).center_y().child(back).child(title), vec![reconnect]);
    let description = device.map(|d| describe(state, d)).unwrap_or_default();
    let connecting = || loading(&name, &description, false, "Connecting video\u{2026}".into(), false, None, t);
    let floating = app.ui.panel.device.float.as_ref().is_some_and(|f| Some(&f.key) == app.ui.panel.device.stream.as_ref().map(|s| &s.key));
    let body = if floating {
        centered(vec![note("This device is floating over the chat.", t), kit::Button::new("Show here").variant("outline").size("xs").on_press(dock_float).build(t)])
    } else {
        match &app.ui.panel.device.stream {
            Some(stream) => {
                // Before `shared` locks: `shows_3d` reads it too.
                let three = shows_3d(app, stream);
                let connected = stream.input.as_ref().is_some_and(|i| i.state.lock().unwrap_or_else(|e| e.into_inner()).admitted);
                let showing = showing(&stream.shared.lock().unwrap_or_else(|e| e.into_inner()), connected, three, Instant::now());
                let over = |screen: El, note: Option<El>| match note {
                    Some(note) => screen.child(row().pin(Some(0.), None, Some(0.), Some(0.)).padding(8.).center().child(note)),
                    None => screen,
                };
                match showing {
                    Showing::Failed(failed) => {
                        let reconnect = kit::Button::new("Reconnect").variant("outline").size("xs").on_press(|s: &mut App| s.ui.panel.device.stream = None).build(t);
                        loading(&name, &description, false, failed, true, Some(reconnect), t)
                    }
                    Showing::Connecting => connecting(),
                    Showing::Live => over(screen(stream, three, stage, &name, t), input_lost(stream, t)),
                    Showing::Retained { notice } => over(screen(stream, three, stage, &name, t), notice.then(|| stage_note("Waiting for device video\u{2026}", t))),
                }
            }
            None => connecting(),
        }
    };
    let stream = app.ui.panel.device.stream.as_ref();
    let body = if streams {
        let mut body = row().grow(1.).min_h(0.).child(body.grow(1.).min_w(0.)).child(rail(app, stream, &name, t, overlays));
        if let Some(tools) = &app.ui.panel.device.tools
            && stream.is_some_and(|s| runs_host_commands(&s.kind))
        {
            let hub_ready = app.ui.panel.device.fixture.is_some() || app.src.net_ref().is_some();
            body = body.child(tools_panel(stream, tools, host_diagnostics(state, data::s(session, "hostId")), hub_ready, t, overlays));
        }
        body
    } else {
        body
    };
    col().grow(1.).min_h(0.).child(top).child(el().h(1.).w_full().fill(t.c.border)).child(body)
}

/// `stage`: the screen area's laid-out size, from the last frame.
pub fn view(app: &App, t: &T, stage: Option<(f32, f32)>, reduced_motion: bool, overlays: &mut Vec<El>) -> El {
    let ui = &app.ui.panel.device;
    if let Some(stream) = &ui.stream {
        stream.duo.reduced_motion.set(reduced_motion);
    }
    let Some(state) = state(app) else {
        return centered(vec![spinner(t), note("Finding devices\u{2026}", t)]);
    };
    if state["onboardingCompleted"] != true || state["hostStatus"] == "disabled" {
        return setup::view(app, state, t);
    }
    if let Some((_, pending, booted)) = ui.opening.iter().find(|(_, key, _)| ui.selected.as_ref() == Some(key)) {
        let device = state["devices"].as_array().into_iter().flatten().find(|d| &key(data::s(d, "hostId"), data::s(d, "id")) == pending);
        let name = device.map_or("Devices", |d| data::s(d, "name"));
        let description = device.map(|d| describe(state, d)).unwrap_or_default();
        return loading(name, &description, true, if *booted { "Opening device\u{2026}" } else { "Starting device\u{2026}" }.into(), false, None, t);
    }
    let thread = super::context(app).map(|(id, _)| id).unwrap_or_default();
    let mut notices = vec![];
    if let Some(error) = &ui.error {
        notices.push(row().w_full().px(12.).py(6.).fill(t.c.destructive.alpha_mul(0.1)).child(text(error.clone()).font(theme::TEXT_XS).color(t.c.destructive_foreground).wrap().grow(1.)));
    }
    let updates = setup::host_updates(state, &ui.setup, t);
    if !updates.is_empty() {
        notices.push(col().w_full().px(12.).py(8.).gap(8.).children(updates));
    }
    let booting: Vec<&str> = state["bootingDevices"].as_array().into_iter().flatten().filter(|d| d["threadId"] == thread.as_str()).map(|d| data::s(d, "name")).collect();
    if !booting.is_empty() {
        notices.push(row().w_full().px(12.).py(6.).child(text(format!("Starting {}\u{2026} This can take a minute.", booting.join(", "))).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap().grow(1.)));
    }
    let showing = session(state, &thread, ui.selected.as_deref()).filter(|_| !ui.browsing);
    // Web's `DeviceDiscoveryWarning`s, over the list only.
    if showing.is_none() {
        for host in hosts(state) {
            let id = data::s(host, "id");
            let Some(detail) = host_diagnostics(state, id) else { continue };
            let tag = format!("{id}\u{0}{detail}");
            if ui.dismissed.contains(&tag) {
                continue;
            }
            let dismiss = kit::Button::new("Dismiss").icon(&icons::X).variant("ghost-muted").size("icon-xs").on_press(move |s: &mut App| s.ui.panel.device.dismissed.push(tag.clone())).build(t).help("Dismiss");
            let lines = col()
                .grow(1.)
                .min_w(0.)
                .gap(2.)
                .child(text(format!("Device discovery warning \u{b7} {}", data::s(host, "label"))).font(theme::XS_MEDIUM).color(t.c.foreground).wrap())
                .child(text(detail.to_owned()).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap());
            notices.push(
                row()
                    .key(format!("device-discovery-{id}"))
                    .role("status")
                    .w_full()
                    .px(12.)
                    .py(8.)
                    .gap(8.)
                    .fill(t.c.warning.alpha_mul(0.1))
                    .child(icon(&icons::TRIANGLE_ALERT, 14.).color(t.c.warning_foreground))
                    .child(lines)
                    .child(dismiss),
            );
        }
    }
    let content = if let Some(session) = showing {
        stream_view(app, state, session, t, stage, overlays)
    } else if state["devices"].as_array().is_some_and(|d| !d.is_empty()) {
        list(app, state, t)
    } else {
        let status = data::s(state, "hostStatus");
        let detail = state["hostStatusDetail"].as_str();
        let line = match status {
            "installing" => detail.unwrap_or("Installing device support\u{2026}").to_owned(),
            "failed" => detail.unwrap_or("The device hub failed to start.").to_owned(),
            "idle" | "starting" => "Finding devices\u{2026}".to_owned(),
            _ => "No simulators or emulators were found on this environment.".to_owned(),
        };
        let mut lines = vec![note(line, t)];
        if !matches!(status, "installing" | "idle" | "starting") {
            lines.push(kit::Button::new("Refresh devices").variant("outline").size("xs").on_press(refresh).build(t));
        } else {
            lines.insert(0, spinner(t));
        }
        centered(lines)
    };
    col().grow(1.).min_h(0.).children(notices).child(content)
}

/// The "More device actions" menu, open, for its scene.
pub fn open_menu(app: &mut App) {
    app.ui.panel.device.menu = Some(Menu::More);
}

/// Device tools, open, for its scene.
pub fn open_tools(app: &mut App) {
    app.ui.panel.device.tools = Some(Tools::default());
}

/// Device tools with one dropdown open, for its scene.
pub fn open_tools_select(app: &mut App, select: &'static str) {
    app.ui.panel.device.tools = Some(Tools { select: Some(select), ..Tools::default() });
}

/// Device tools with everything web adds past the settings: host diagnostics, element frames
/// over the screen and an open event log, scrolled to its end.
pub fn tools_more_fixture(app: &mut App) {
    if let Some(state) = app.ui.panel.device.fixture.as_mut() {
        state["hostStatuses"] = json!({"local": {"status": "ready", "detail": "Android emulators: adb is not on PATH, so only iOS simulators are listed. Install Android platform-tools to add emulators."}});
    }
    app.ui.panel.device.tools = Some(Tools { to_end: true, ..Tools::default() });
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return };
    let ax = |id: &str, label: &str, [x, y, width, height]: [f32; 4]| inspect::AxElement { id: id.into(), label: label.into(), x, y, width, height };
    stream.ax = Some(inspect::Feed::fixed(Some(vec![
        ax("title", "Welcome back", [0.08, 0.12, 0.6, 0.05]),
        ax("email", "Email", [0.08, 0.24, 0.84, 0.06]),
        ax("password", "Password", [0.08, 0.33, 0.84, 0.06]),
        ax("sign-in", "Sign in", [0.08, 0.44, 0.84, 0.065]),
        ax("forgot", "", [0.3, 0.53, 0.4, 0.035]),
        ax("tab-home", "Home", [0.04, 0.9, 0.28, 0.07]),
        ax("tab-settings", "Settings", [0.68, 0.9, 0.28, 0.07]),
    ])));
    let entry = |id: i64, time: &str, summary: &str| inspect::LogEntry { id, timestamp: format!("2026-11-22T{time}.000Z"), summary: summary.into() };
    stream.log = Some(inspect::Feed::fixed(vec![
        entry(1, "10:14:02", "Launched com.example.app"),
        entry(2, "10:14:05", "Tap (196, 380) on \"Email\""),
        entry(3, "10:14:09", "Typed 18 characters"),
        entry(4, "10:14:12", "Tap (196, 456) on \"Sign in\""),
        entry(5, "10:14:13", "Alert: \"Wrong password\""),
        entry(6, "10:14:15", "Tap (196, 520) on \"OK\""),
    ]));
}

/// A device whose first frame hasn't come (`connecting`), whose input socket dropped under a live
/// picture (`input-lost`), or whose feed has been reconnecting for three seconds (`waiting`), for
/// scenes.
pub fn stream_state_fixture(app: &mut App, state: &str) {
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return };
    let (input, _) = input::Input::channel(false);
    let mut shared = stream.shared.lock().unwrap_or_else(|e| e.into_inner());
    match state {
        "connecting" => shared.frames = 0,
        "waiting" => {
            input.state.lock().unwrap_or_else(|e| e.into_inner()).admitted = true;
            shared.waiting = Instant::now().checked_sub(Duration::from_secs(3));
        }
        _ => {}
    }
    drop(shared);
    if state != "connecting" {
        stream.input = Some(input);
    }
}

/// Device setup on `step`, for scenes: the hub off on the first, then this Mac with Xcode and no
/// Android SDK beside a remote host whose tools failed to start.
pub fn setup_fixture(app: &mut App, step: usize) {
    let Some(state) = app.ui.panel.device.fixture.as_mut() else { return };
    state["onboardingCompleted"] = json!(false);
    if step == 0 {
        state["hostStatus"] = json!("disabled");
        state["agentAccessEnabled"] = json!(false);
    } else {
        state["hosts"] = json!([
            {"id": "local", "label": "This Mac", "kind": "local", "hubInstalled": true, "agentDeviceInstalled": true, "platforms": [
                {"platform": "ios", "available": true},
                {"platform": "android", "available": false, "reason": "The Android SDK was not found. Install Android Studio or set ANDROID_HOME."}
            ]},
            {"id": "studio", "label": "Studio Mac", "kind": "ssh", "hubInstalled": true, "agentDeviceInstalled": false, "platforms": [{"platform": "ios", "available": true}]}
        ]);
        state["hostStatuses"] = json!({"local": {"status": "ready"}, "studio": {"status": "failed", "detail": "ssh: connect to host studio.local port 22: Connection refused"}});
        state["supportsHostRetry"] = json!(true);
    }
    app.ui.panel.device.setup = setup::Setup::at(step);
}

/// A stopped device the panel is starting, for its scene.
pub fn opening_fixture(app: &mut App) {
    let pending = key("local", "ios-se");
    app.ui.panel.device.selected = Some(pending.clone());
    app.ui.panel.device.opening.push((0, pending, false));
}

/// The device floating over the chat, for its scene.
pub fn float_fixture(app: &mut App) {
    let Some(key) = app.ui.panel.device.stream.as_ref().map(|s| s.key.clone()) else { return };
    // The chat area the first layout reports, so the scene's single frame draws the float.
    let area = [0., theme::layout::TOPBAR_H, 1440., 900. - theme::layout::TOPBAR_H];
    app.ui.panel.device.float = Some(Float { key, frame: None, start: None, area });
    app.ui.shell.panel_open = false;
}

/// Recorded device states for the panel's scenes, showing the first session.
pub fn fixture(app: &mut App, sessions: Value) {
    let thread = super::context(app).map(|(id, _)| id).unwrap_or_default();
    // Activating the Device surface browses the list; a scene shows its session.
    app.ui.panel.device.browsing = false;
    let sessions: Vec<Value> = sessions.as_array().into_iter().flatten().map(|s| json!({"threadId": thread, "hostId": s["hostId"], "deviceId": s["deviceId"], "platform": s["platform"], "openedAt": "2026-11-16T10:00:00.000Z"})).collect();
    app.ui.panel.device.fixture = Some(json!({
        "hostStatus": "ready", "hostStatuses": {}, "onboardingCompleted": true, "agentAccessEnabled": true, "hubBasePath": "/api/device-hub", "revision": 1,
        "hosts": [{"id": "local", "label": "This Mac", "kind": "local", "platforms": [], "hubInstalled": true, "agentDeviceInstalled": true}],
        "easHosts": [{"id": "eas", "label": "EAS", "kind": "eas"}],
        "devices": [
            {"hostId": "local", "id": "ios-16", "platform": "ios", "name": "iPhone 16 Pro", "version": "iOS 18.2", "booted": true, "physical": false},
            {"hostId": "local", "id": "ios-se", "platform": "ios", "name": "iPhone SE (3rd generation)", "version": "iOS 18.2", "booted": false, "physical": false},
            {"hostId": "local", "id": "ipad", "platform": "ios", "name": "iPad Air 13-inch (M2)", "version": "iOS 18.2", "booted": false, "physical": false},
            {"hostId": "local", "id": "pixel", "platform": "android", "name": "Pixel 9", "version": "Android 15", "booted": true, "physical": false},
            {"hostId": "local", "id": "fold", "platform": "android", "name": "Pixel 9 Pro Fold", "version": "Android 15", "booted": true, "physical": false},
            {"hostId": "local", "id": "ios-18", "platform": "ios", "name": "iPhone 18 Pro", "version": "iOS 26.0", "booted": true, "physical": false},
            {"hostId": "local", "id": "duo", "platform": "ios", "name": "iPhone Duo", "version": "iOS 26.0", "booted": true, "physical": false},
            {"hostId": "local", "id": "ipad-pro", "platform": "ios", "name": "iPad Pro 13-inch (M5)", "version": "iOS 26.0", "booted": true, "physical": false},
            {"hostId": "eas", "id": "eas-16", "platform": "ios", "name": "iPhone 16 (EAS)", "version": "iOS 18.2", "booted": true, "physical": false}
        ],
        "sessions": sessions,
    }));
    let first = app.ui.panel.device.fixture.as_ref().and_then(|state| {
        let session = state["sessions"].as_array()?.first()?;
        Some((key(data::s(session, "hostId"), data::s(session, "deviceId")), transport(state, session), session["platform"] == "android", host_kind(state, session).to_owned()))
    });
    app.ui.panel.device.stream = first.map(|(key, transport, android, kind)| fixture_stream(key, transport, android, kind));
    sync_phone(app);
}

/// An emulated foldable whose last posture change timed out, for scenes.
pub fn fold_fixture(app: &mut App) {
    let Some(stream) = app.ui.panel.device.stream.as_ref() else { return };
    let mut fold = stream.fold.lock().unwrap_or_else(|e| e.into_inner());
    fold.state = Some(FoldState { supported: true, posture: Some("half_opened".into()), hinge_angle: Some(90.) });
    fold.angle = Some(90.);
    fold.error = Some("Fold command timed out.".into());
    fold.read_for = Some(stream.pixels.size());
    drop(fold);
    sync_phone(app);
}

/// An iPad Pro 13-inch with its Magic Keyboard on, turned landscape right, for scenes.
pub fn keyboard_fixture(app: &mut App) {
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return };
    let (input, _) = input::Input::channel(false);
    let mut state = input.state.lock().unwrap_or_else(|e| e.into_inner());
    state.admitted = true;
    state.screen = Some(input::Screen { width: 2752., height: 2064., orientation: "landscape_right".into(), ..Default::default() });
    drop(state);
    stream.input = Some(input);
    stream.keyboard = true;
    sync_phone(app);
}

/// An iPhone Duo held open in a laptop stand, for scenes.
pub fn duo_fixture(app: &mut App) {
    duo_fixture_at(app, 3, 110., Some("laptop"));
}

/// An iPhone Duo showing display `screen_id` (1 the cover, 3 the inner) with its hinge at `angle`
/// in stand `pose`, held as that display's framebuffer reads upright, for scenes.
pub fn duo_fixture_at(app: &mut App, screen_id: u32, angle: f64, pose: Option<&str>) {
    duo_fixture_with(app, screen_id, angle, pose, None);
}

/// As `duo_fixture_at`, with a hinge command to `requested` degrees the device hasn't answered,
/// the hinge already eased to it.
pub fn duo_fixture_with(app: &mut App, screen_id: u32, angle: f64, pose: Option<&str>, requested: Option<f64>) {
    sync_phone(app);
    let Some(stream) = app.ui.panel.device.stream.as_mut() else { return };
    let cover = screen_id == 1;
    stream.pixels = if cover { fixture_screen(393, 852) } else { fixture_screen(852, 392) };
    let (input, _) = input::Input::channel(false);
    let mut state = input.state.lock().unwrap_or_else(|e| e.into_inner());
    state.admitted = true;
    state.screen = Some(input::Screen {
        width: if cover { 1179. } else { 2868. },
        height: if cover { 2556. } else { 1320. },
        orientation: if cover { "portrait" } else { "landscape_left" }.into(),
        screen_id: Some(screen_id),
        supports_hinge: true,
        supports_physical: true,
        hinge_angle: Some(angle),
        hinge_pose: pose.map(Into::into),
    });
    if let Some(requested) = requested {
        state.duo.enqueue(json!({"control": "angle", "value": requested}), Instant::now());
    }
    drop(state);
    stream.input = Some(input);
    let model = stream.phone.as_ref().map(|(_, m)| m.clone()).filter(|m| m.hinge.is_some());
    let snaps = |panel, angle| model.as_ref().map_or(vec![], |m| duo::snaps(&duo::rest_frames(m, angle, panel), panel));
    if let Some(screen) = screen_state(stream)
        && let Some((pose, _)) = stream.duo.screen(&screen, motion::IDENTITY, &snaps)
    {
        stream.motion.set_pose(pose, now_ms(), true);
    }
    if stream.duo.preview(requested.map(|a| a as f32)).is_some() {
        stream.duo.angle = requested.unwrap_or(angle) as f32;
    }
    sync_phone(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_scenes_show_their_device() {
        for name in ["panel-device-stream", "panel-device-3d-model", "panel-device-fold", "panel-device-keyboard", "panel-device-duo", "panel-device-duo-closed", "panel-device-duo-cover-open", "panel-device-duo-book", "panel-device-duo-open", "panel-device-duo-preview", "panel-device-connecting", "panel-device-input-lost", "panel-device-tools-android", "panel-device-waiting", "panel-device-tools-select"] {
            let mut s = App::new();
            (super::super::SCENES.iter().find(|(n, _)| *n == name).unwrap().1)(&mut s);
            let thread = super::super::context(&s).map(|(id, _)| id).unwrap_or_default();
            let ui = &s.ui.panel.device;
            assert!(!ui.browsing && state(&s).is_some_and(|state| session(state, &thread, ui.selected.as_deref()).is_some()), "{name} shows the list");
        }
    }

    #[test]
    fn a_dropped_feed_keeps_its_last_frame_until_the_panel_gives_up() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let shared = Mutex::new(Shared::default());
        let peek = |f: &dyn Fn(&Shared) -> bool| f(&shared.lock().unwrap());
        assert!(peek(&|s| showing(s, true, true, at(0)) == Showing::Connecting));
        assert!(peek(&|s| !gives_up(s, start, at(14)) && gives_up(s, start, at(15))), "no first frame in 15 s gives up");
        video::lost(&shared, at(0));
        assert!(peek(&|s| s.waiting.is_none()), "nothing to keep before the first frame");

        video::paint(&fixture_screen(1, 1), &shared, &|| {}, 1, 1, vec![0; 4]);
        assert!(peek(&|s| showing(s, true, true, at(1)) == Showing::Live && !gives_up(s, start, at(60))));
        video::lost(&shared, at(20));
        video::lost(&shared, at(21));
        assert!(peek(&|s| s.waiting == Some(at(20))), "the first drop starts the wait");
        assert!(peek(&|s| showing(s, true, true, at(21)) == Showing::Retained { notice: false }));
        assert!(peek(&|s| showing(s, true, true, at(22)) == Showing::Retained { notice: true }), "the note shows after two silent seconds");
        assert!(peek(&|s| showing(s, false, true, at(22)) == Showing::Connecting), "without input the loading view returns");
        assert!(peek(&|s| showing(s, true, false, at(22)) == Showing::Connecting), "only the 3D phone keeps its frame");
        assert!(peek(&|s| !gives_up(s, start, at(34)) && gives_up(s, start, at(35))), "15 s without a frame since the drop gives up");

        video::paint(&fixture_screen(1, 1), &shared, &|| {}, 1, 1, vec![0; 4]);
        assert!(peek(&|s| s.waiting.is_none() && showing(s, true, true, at(40)) == Showing::Live), "a frame ends the wait");
        shared.lock().unwrap().failed = Some(NO_VIDEO.into());
        assert!(peek(&|s| showing(s, true, true, at(40)) == Showing::Failed(NO_VIDEO.into()) && !gives_up(s, start, at(99))));
    }

    #[test]
    fn location_needs_both_fields_in_range() {
        assert_eq!(location_input(" 37.7749", "-122.4194 "), Some((37.7749, -122.4194)));
        assert_eq!(location_input("", "18.0686"), None);
        assert_eq!(location_input("90.5", "0"), None);
        assert_eq!(location_input("0", "180.1"), None);
        assert_eq!(location_input("north", "0"), None);
    }

    #[test]
    fn each_platform_offers_webs_permissions() {
        let values = |android| permissions(android).iter().map(|p| p.0).collect::<Vec<_>>();
        assert_eq!(values(false).len(), 11);
        assert_eq!(values(true), ["camera", "microphone", "photos", "contacts", "calendar", "location", "notifications", "motion"], "adb can't set reminders, media library or Face ID");
        assert_eq!(permission(false, 9), "media-library");
        assert_eq!(permission(true, 9), "motion", "a pick past Android's list clamps");
    }

    #[test]
    fn a_duo_showing_its_cover_faces_the_cover_at_any_hinge_angle() {
        for (name, angle) in [("panel-device-duo-closed", 0.), ("panel-device-duo-cover-open", 150.)] {
            let mut s = App::new();
            (super::super::SCENES.iter().find(|(n, _)| *n == name).unwrap().1)(&mut s);
            let stream = s.ui.panel.device.stream.as_ref().unwrap();
            let (_, model) = stream.phone.as_ref().unwrap();
            assert_eq!(stream.duo.angle, angle);
            let (_, normal, _) = duo::rest_frames(model, angle, 1)[0];
            assert!(motion::rotate(normal, stream.motion.rotation)[2] > 0.93, "{name}: the cover faces the camera, turned at most its snap's yaw limit");
            assert_eq!(stream.duo.rest_face, duo::RestFace::Cover);
        }
    }

    #[test]
    fn mjpeg_parts_split_by_length_or_boundary() {
        assert_eq!(boundary("multipart/x-mixed-replace; boundary=frame").as_deref(), Some("frame"));
        assert_eq!(boundary("multipart/x-mixed-replace;boundary=\"--b1\"").as_deref(), Some("--b1"));
        assert_eq!(boundary("image/jpeg"), None);
        let mut buf = b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 3\r\n\r\nabc\r\n--frame\r\nContent-Type: image/jpeg\r\n\r\nxyz\r\n--frame\r\nContent-Length: 9\r\n\r\npart".to_vec();
        assert_eq!(take_part(&mut buf, "frame").as_deref(), Some(&b"abc"[..]));
        assert_eq!(take_part(&mut buf, "frame").as_deref(), Some(&b"xyz"[..]), "no length: up to the next boundary");
        assert_eq!(take_part(&mut buf, "frame"), None, "a part still arriving waits");
        buf.extend_from_slice(b"ial!\r\n");
        assert_eq!(take_part(&mut buf, "frame").as_deref(), Some(&b"partial!\r"[..]));
        let mut dashed = b"----b1\r\n\r\nhi\r\n----b1\r\n".to_vec();
        assert_eq!(take_part(&mut dashed, "--b1").as_deref(), Some(&b"hi"[..]));
    }

    #[test]
    fn each_host_kind_streams_as_web_picks() {
        let state = json!({
            "hosts": [{"id": "local", "kind": "local"}, {"id": "box", "kind": "ssh"}],
            "simlockHosts": [{"id": "lock", "kind": "simlock"}],
            "sessions": [
                {"threadId": "t", "hostId": "local", "deviceId": "a", "platform": "ios", "openedAt": "2026-01-01T00:00:00Z"},
                {"threadId": "t", "hostId": "box", "deviceId": "b", "platform": "ios", "openedAt": "2026-01-02T00:00:00Z"},
                {"threadId": "u", "hostId": "lock", "deviceId": "c", "platform": "ios", "openedAt": "2026-01-03T00:00:00Z"}
            ]
        });
        let newest = session(&state, "t", None).unwrap();
        assert_eq!(newest["deviceId"], "b", "the newest session for the thread");
        assert_eq!(session(&state, "t", Some(key("local", "a").as_str())).unwrap()["deviceId"], "a", "a picked device wins");
        assert_eq!(transport(&state, newest), Transport::Avcc { mjpeg: true });
        assert_eq!(transport(&state, &state["sessions"][2]), Transport::Avcc { mjpeg: false }, "Simlock streams AVCC only");
        assert_eq!(transport(&state, &json!({"hostId": "local", "platform": "android"})), Transport::Semu);
        assert_eq!(transport(&json!({"easHosts": [{"id": "e", "kind": "eas"}]}), &json!({"hostId": "e", "platform": "ios"})), Transport::WebRtc);
        assert_eq!(
            helper_url("http://h:3000/", "A B/1", "box", "t+k", None, "mjpeg"),
            "http://h:3000/api/device-hub/vendor/serve-sim/helper/A%20B%2F1/stream.mjpeg?wsTicket=t%2Bk&hostId=box"
        );
        assert_eq!(helper_url("http://h:3000", "d", "box", "t", Some(3), "avcc"), "http://h:3000/api/device-hub/vendor/serve-sim/helper/d/panel/3/stream.avcc?wsTicket=t&hostId=box");
        let devices = json!({"hosts": [{"id": "local", "label": "This Mac", "kind": "local"}], "devices": [
            {"hostId": "local", "id": "1", "platform": "android", "name": "Pixel", "version": "Android 15", "booted": false},
            {"hostId": "local", "id": "2", "platform": "ios", "name": "iPhone SE", "version": "iOS 18", "booted": false},
            {"hostId": "local", "id": "3", "platform": "ios", "name": "iPad", "version": "iOS 18", "booted": true}
        ]});
        let groups = grouped(&devices);
        let names: Vec<(&str, Vec<&str>)> = groups.iter().map(|(t, l)| (*t, l.iter().map(|d| data::s(d, "name")).collect())).collect();
        assert_eq!(names, vec![("iOS Simulators", vec!["iPad", "iPhone SE"]), ("Android Emulators", vec!["Pixel"])]);
        assert_eq!(subtitle(&devices, &devices["devices"][2]), "This Mac · iOS 18 · Running");
    }

    #[test]
    fn a_failed_fold_change_restores_the_angle_and_reads_the_posture_again() {
        let opened = br#"{"ok":true,"fold":{"supported":true,"posture":"opened","hingeAngle":null}}"#;
        assert_eq!(parse_fold(opened), Ok(FoldState { supported: true, posture: Some("opened".into()), hinge_angle: None }));
        assert_eq!(parse_fold(br#"{"ok":true,"fold":{"supported":true,"posture":"sideways","hingeAngle":null}}"#), Err("Unexpected Android fold response.".into()));
        assert_eq!(parse_fold(br#"{"ok":false}"#), Err("Unexpected Android fold response.".into()));
        assert_eq!(fold_error(r#"{"ok":false,"error":"Emulator has no hinge"}"#), "Emulator has no hinge");
        assert_eq!(fold_error("HTTP 502"), "Fold command failed (502).");
        assert_eq!(fold_error("http://h/api: timed out reading response"), "Fold command timed out.");

        let mut fold = Fold::default();
        let size = (1080, 2400);
        assert!(fold.wants_read(size) && !fold.wants_read(size), "one readout per screen size");
        assert_eq!(fold.read(size, Err("HTTP 503".into())), None, "a failed read retries");
        assert_eq!(fold.read(size, parse_fold(opened)), Some(true));
        assert_eq!(fold.angle, Some(180.));
        assert!(fold.begin("closed") && !fold.begin("opened"), "one change at a time");
        assert_eq!(fold.angle, Some(0.), "the change shows the angle it asked for");
        assert!(!fold.wants_read((1080, 1200)), "a change in flight owns the posture");
        fold.finish(Err(fold_error("HTTP 500")));
        assert_eq!((fold.angle, fold.error.as_deref(), fold.pending), (Some(180.), Some("Fold command failed (500)."), false));
        assert!(fold.wants_read(size), "after a failure the posture is read again, even at the same size");
        let closed = parse_fold(br#"{"ok":true,"fold":{"supported":true,"posture":"closed","hingeAngle":3}}"#);
        assert_eq!(fold.read((1080, 1200), closed.clone()), Some(false), "a readout for another size is stale");
        assert_eq!(fold.read(size, closed), Some(true));
        assert_eq!((fold.angle, fold.state.as_ref().and_then(|f| f.posture.as_deref())), (Some(3.), Some("closed")));
    }

    #[test]
    fn a_streaming_device_builds_its_3d_view_and_rail() {
        // The view locks the stream's state; building it on a thread turns a deadlock into a failure.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut app = crate::App::new();
            fixture(&mut app, json!([{"hostId": "local", "deviceId": "ios-16", "platform": "ios"}]));
            let state = app.ui.panel.device.fixture.clone().unwrap();
            let stream = app.ui.panel.device.stream.as_ref().unwrap();
            let shows = shows_3d(&app, stream);
            drop(stream_view(&app, &state, &state["sessions"][0], &crate::theme::theme(true), Some((800., 700.)), &mut Vec::new()));
            let _ = tx.send(shows);
        });
        let shows = rx.recv_timeout(Duration::from_secs(20)).expect("the device view builds without deadlocking");
        assert!(shows, "a streaming iPhone shows web's default 3D view");
    }

    #[test]
    fn host_diagnostics_come_from_ready_hosts_and_the_hubs_own_endpoints() {
        let state = json!({
            "hostStatus": "ready", "hostStatusDetail": "adb is not on PATH",
            "hosts": [{"id": "local", "kind": "local"}, {"id": "box", "kind": "ssh"}, {"id": "mini", "kind": "ssh"}],
            "hostStatuses": {"box": {"status": "ready", "detail": "Xcode is missing"}, "mini": {"status": "installing", "detail": "Downloading"}}
        });
        assert_eq!(host_diagnostics(&state, "local"), Some("adb is not on PATH"), "the local host falls back to the hub's detail");
        assert_eq!(host_diagnostics(&state, "box"), Some("Xcode is missing"));
        assert_eq!(host_diagnostics(&state, "mini"), None, "only a ready host reports diagnostics");
        assert_eq!(host_diagnostics(&state, "gone"), None);
        assert_eq!(
            ax_endpoint(false, "box", "A B"),
            ("/api/device-hub/vendor/serve-sim/helper/A%20B/ax".to_owned(), "hostId=box".to_owned())
        );
        assert_eq!(ax_endpoint(true, "box", "emulator-5554"), ("/api/device-hub/vendor/serve-emu/api/accessibility".to_owned(), "device=emulator-5554&hostId=box".to_owned()));
    }
}
