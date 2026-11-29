//! Web's WebRTC device feed (`readWebRtc` in the client runtime's stream client): one receive-only
//! H.264 video, every candidate in the offer since serve-sim takes no trickled ICE, and its frames
//! decoded and painted like the AVCC and serve-emu feeds.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rune::Pixels;
use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, CandidateKind, Event, IceConnectionState, Input, Output, Rtc};

use super::h264::{self, Feed};
use super::{Shared, video};

mod net;
mod turn;

use net::{Link, Net, Origin};

/// Web's `ICE_GATHERING_TIMEOUT_MS` and `ICE_GATHERING_MAX_TIMEOUT_MS`.
pub const GATHER: Duration = Duration::from_secs(2);
const GATHER_MAX: Duration = Duration::from_secs(4);
/// Web's `WEBRTC_STALL_TIMEOUT_MS`: a feed that showed frames and then none this long reconnects.
const STALL: Duration = Duration::from_secs(15);
/// Web's `TRANSPORT_PROBE_TIMEOUT_MS`.
const PROBE: Duration = Duration::from_secs(5);
/// Web's `RETRY_DELAY_MS`.
const RETRY: Duration = Duration::from_secs(1);
const KEYFRAME_EVERY: Duration = Duration::from_secs(1);
const STUN_RESEND: Duration = Duration::from_millis(500);
const STUN_PORT: u16 = 3478;
const TURNS_PORT: u16 = 5349;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub servers: Vec<IceServer>,
    /// `iceTransportPolicy: "relay"`: only TURN-relayed candidates go in the offer.
    pub relay: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

/// The `/api` stream settings (`streamSettings` on EAS, else `stream`) when they say the device
/// streams WebRTC; anything unreadable keeps the feed it has, as web's schema decode does.
pub fn settings(api: &Value) -> Option<Settings> {
    let stream = api.get("streamSettings").filter(|v| !v.is_null()).or_else(|| api.get("stream"))?;
    if stream["transport"] != "webrtc" {
        return None;
    }
    let relay = match stream.get("iceTransportPolicy") {
        None => false,
        Some(policy) if policy == "all" => false,
        Some(policy) if policy == "relay" => true,
        Some(_) => return None,
    };
    let servers = match stream.get("iceServers") {
        None => vec![],
        Some(list) => list.as_array()?.iter().map(ice_server).collect::<Option<_>>()?,
    };
    Some(Settings { servers, relay })
}

fn ice_server(server: &Value) -> Option<IceServer> {
    let urls = match &server["urls"] {
        Value::String(url) => vec![url.clone()],
        Value::Array(urls) => urls.iter().map(|u| u.as_str().map(str::to_owned)).collect::<Option<_>>()?,
        _ => return None,
    };
    let text = |key: &str| match server.get(key) {
        None => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(_) => None,
    };
    Some(IceServer { urls, username: text("username")?, credential: text("credential")? })
}

#[derive(Debug, PartialEq)]
pub enum IceUrl {
    Stun(String),
    Turn(String, Via),
}

/// How a TURN server is reached: `turn:` over UDP or `?transport=tcp`, `turns:` over TLS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Via {
    Udp,
    Tcp,
    Tls,
}

/// A `stun:`, `turn:` or `turns:` URL's `host:port` and, for TURN, its transport.
pub fn ice_url(url: &str) -> Option<IceUrl> {
    let (scheme, rest) = url.split_once(':')?;
    let (address, query) = rest.split_once('?').unwrap_or((rest, ""));
    if address.is_empty() || address.starts_with(':') {
        return None;
    }
    let has_port = match address.rfind(']') {
        Some(end) => address[end..].contains(':'),
        None => address.contains(':'),
    };
    let scheme = scheme.to_ascii_lowercase();
    let port = if scheme == "turns" { TURNS_PORT } else { STUN_PORT };
    let address = if has_port { address.to_owned() } else { format!("{address}:{port}") };
    let transport = query.split('&').find_map(|p| p.strip_prefix("transport=")).map(str::to_ascii_lowercase);
    match (scheme.as_str(), transport.as_deref()) {
        ("stun", _) => Some(IceUrl::Stun(address)),
        ("turn", None | Some("udp")) => Some(IceUrl::Turn(address, Via::Udp)),
        ("turn", Some("tcp")) => Some(IceUrl::Turn(address, Via::Tcp)),
        ("turns", None | Some("tcp")) => Some(IceUrl::Turn(address, Via::Tls)),
        _ => None,
    }
}

/// Web's rule for an offer gathered before every server answered: with no server-reflexive or
/// relayed candidate yet, the next offer waits twice as long, up to 4 s; then it goes as gathered.
pub fn gather_longer(complete: bool, kinds: &[CandidateKind], deadline: Duration) -> Option<Duration> {
    let reflexive = kinds.iter().any(|k| matches!(k, CandidateKind::ServerReflexive | CandidateKind::Relayed));
    (!complete && !reflexive && deadline < GATHER_MAX).then(|| (deadline * 2).min(GATHER_MAX))
}

/// Web's offer body: serve-sim pairs the session with its `webrtc/close`.
pub fn offer_body(sdp: &str, session: &str) -> Value {
    json!({ "type": "offer", "sdp": sdp, "sessionId": session, "codec": "h264" })
}

/// The answer's SDP, when the reply is one.
pub fn answer_sdp(reply: &Value) -> Option<&str> {
    (reply["type"] == "answer").then(|| reply["sdp"].as_str()).flatten()
}

/// Where a device's WebRTC signalling goes, behind the server's device-hub proxy.
pub struct Signal {
    pub api: String,
    pub offer: String,
    pub close: String,
    /// The environment's credential; iOS URLs carry a media ticket instead.
    pub auth: Option<s5_net::Auth>,
}

#[derive(Debug, PartialEq)]
enum Offered {
    Answer(String),
    /// 401 or 403: the panel shows the stream failed.
    Refused,
    /// Anything else, 409 included (another viewer is still negotiating): retried a second later.
    Retry,
}

impl Signal {
    fn request(&self, method: &str, url: &str, timeout: Duration) -> Result<ureq::Request, String> {
        let request = ureq::AgentBuilder::new().timeout(timeout).build().request(method, url);
        match &self.auth {
            Some(auth) => auth.apply(request),
            None => Ok(request),
        }
    }

    /// Web's `probeWebRtc`: an unreadable answer keeps the default path.
    pub fn probe(&self) -> Option<Settings> {
        let response = self.request("GET", &self.api, PROBE).ok()?.call().ok()?;
        settings(&response.into_json::<Value>().ok()?)
    }

    fn offer(&self, sdp: &str, session: &str) -> Offered {
        let Ok(request) = self.request("POST", &self.offer, Duration::from_secs(10)) else { return Offered::Retry };
        match request.send_json(offer_body(sdp, session)) {
            Ok(response) => match response.into_json::<Value>().ok().as_ref().and_then(answer_sdp) {
                Some(sdp) => Offered::Answer(sdp.to_owned()),
                None => Offered::Retry,
            },
            Err(ureq::Error::Status(401 | 403, _)) => Offered::Refused,
            Err(_) => Offered::Retry,
        }
    }

    /// Releases serve-sim's capture session; best effort, as web's `keepalive` fetch.
    fn close(&self, session: &str) {
        if let Ok(request) = self.request("POST", &self.close, Duration::from_secs(2)) {
            let _ = request.send_json(json!({ "sessionId": session }));
        }
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes);
    bytes
}

fn session_id() -> String {
    let hex: String = random::<16>().iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// One offer's peer connection: str0m without I/O, so a test can wire it to another peer.
pub struct Peer {
    rtc: Rtc,
    mid: Mid,
    pending: Option<SdpPendingOffer>,
}

#[derive(Debug)]
pub enum Step {
    Send { source: SocketAddr, destination: SocketAddr, data: Vec<u8> },
    /// One Annex B access unit, and whether RTP carried it with no gap since the last.
    Frame(Vec<u8>, bool),
    Connected,
    /// ICE lost every pair: str0m's nearest to web's `failed`.
    Disconnected,
    Wait(Instant),
}

impl Peer {
    pub fn offer(now: Instant, candidates: Vec<Candidate>) -> Result<(Self, String), String> {
        let mut rtc = Rtc::builder().clear_codecs().enable_h264(true).build(now);
        for candidate in candidates {
            rtc.add_local_candidate(candidate);
        }
        let mut change = rtc.sdp_api();
        let mid = change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending) = change.apply().ok_or("Nothing to offer.")?;
        Ok((Self { rtc, mid, pending: Some(pending) }, offer.to_sdp_string()))
    }

    pub fn answer(&mut self, sdp: &str) -> Result<(), String> {
        let answer = SdpAnswer::from_sdp_string(sdp).map_err(|e| e.to_string())?;
        let pending = self.pending.take().ok_or("The offer was already answered.")?;
        self.rtc.sdp_api().accept_answer(pending, answer).map_err(|e| e.to_string())
    }

    pub fn receive(&mut self, now: Instant, source: SocketAddr, destination: SocketAddr, data: &[u8]) {
        let Ok(contents) = data.try_into() else { return };
        let _ = self.rtc.handle_input(Input::Receive(now, Receive { proto: Protocol::Udp, source, destination, contents }));
    }

    pub fn tick(&mut self, now: Instant) {
        let _ = self.rtc.handle_input(Input::Timeout(now));
    }

    pub fn keyframe(&mut self) {
        if let Some(mut writer) = self.rtc.writer(self.mid) {
            let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
        }
    }

    pub fn poll(&mut self) -> Step {
        loop {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(at)) => return Step::Wait(at),
                Ok(Output::Transmit(t)) => return Step::Send { source: t.source, destination: t.destination, data: t.contents.into() },
                Ok(Output::Event(Event::Connected)) => return Step::Connected,
                Ok(Output::Event(Event::IceConnectionStateChange(IceConnectionState::Disconnected))) => return Step::Disconnected,
                Ok(Output::Event(Event::MediaData(media))) if media.mid == self.mid => return Step::Frame(media.data.to_vec(), media.contiguous),
                Ok(Output::Event(_)) => {}
                Err(_) => return Step::Disconnected,
            }
        }
    }
}

/// Minimal STUN (RFC 8489): a Binding request and the mapped address in its success response.
mod stun {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    pub const COOKIE: u32 = 0x2112_a442;
    const BINDING: u16 = 0x0001;
    const BINDING_OK: u16 = 0x0101;
    const MAPPED_ADDRESS: u16 = 0x0001;
    const XOR_MAPPED_ADDRESS: u16 = 0x0020;

    pub fn binding(tid: &[u8; 12]) -> Vec<u8> {
        let mut out = Vec::with_capacity(20);
        out.extend_from_slice(&BINDING.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&COOKIE.to_be_bytes());
        out.extend_from_slice(tid);
        out
    }

    /// A message's type, transaction and attributes, when it is STUN.
    pub fn parse(data: &[u8]) -> Option<(u16, [u8; 12], Vec<(u16, &[u8])>)> {
        if data.len() < 20 || data[0] >> 6 != 0 || u32::from_be_bytes(data[4..8].try_into().ok()?) != COOKIE {
            return None;
        }
        let kind = u16::from_be_bytes([data[0], data[1]]);
        let length = u16::from_be_bytes([data[2], data[3]]) as usize;
        let tid: [u8; 12] = data[8..20].try_into().ok()?;
        Some((kind, tid, attributes(data.get(20..20 + length)?)?))
    }

    /// A message body's attributes, each padded to four bytes.
    pub fn attributes(body: &[u8]) -> Option<Vec<(u16, &[u8])>> {
        let mut out = vec![];
        let mut at = 0;
        while at + 4 <= body.len() {
            let key = u16::from_be_bytes([body[at], body[at + 1]]);
            let len = u16::from_be_bytes([body[at + 2], body[at + 3]]) as usize;
            out.push((key, body.get(at + 4..at + 4 + len)?));
            at += 4 + len.div_ceil(4) * 4;
        }
        Some(out)
    }

    /// An address attribute's IPv4 address, undoing the XOR for the `XOR-` kinds.
    pub fn address(value: &[u8], xor: bool) -> Option<SocketAddr> {
        if value.len() < 8 || value[1] != 1 {
            return None;
        }
        let mask = if xor { COOKIE } else { 0 };
        let port = u16::from_be_bytes([value[2], value[3]]) ^ if xor { (COOKIE >> 16) as u16 } else { 0 };
        let ip = u32::from_be_bytes(value[4..8].try_into().ok()?) ^ mask;
        Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port))
    }

    /// A Binding success response's transaction and mapped address.
    pub fn mapped(data: &[u8]) -> Option<([u8; 12], SocketAddr)> {
        let (kind, tid, attributes) = parse(data)?;
        if kind != BINDING_OK {
            return None;
        }
        let xored = attributes.iter().find(|(k, _)| *k == XOR_MAPPED_ADDRESS).and_then(|(_, v)| address(v, true));
        let plain = || attributes.iter().find(|(k, _)| *k == MAPPED_ADDRESS).and_then(|(_, v)| address(v, false));
        Some((tid, xored.or_else(plain)?))
    }
}

/// The local address the OS sends to `to` from; connecting a UDP socket sends nothing.
fn route(to: SocketAddr) -> Option<IpAddr> {
    let any: IpAddr = if to.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect(to).ok()?;
    Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_unspecified())
}

/// A server's address, IPv4 first as browsers try it.
fn resolve(address: &str) -> Option<SocketAddr> {
    address.to_socket_addrs().ok()?.min_by_key(SocketAddr::is_ipv6)
}

fn link_local(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.segments()[0] & 0xffc0 == 0xfe80,
    }
}

/// A browser's host candidates: every interface's address but loopback and link-local, or
/// loopback alone when nothing else is up.
pub fn host_ips(addresses: &[IpAddr]) -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = vec![];
    for ip in addresses.iter().filter(|ip| !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() && !link_local(ip)) {
        if !out.contains(ip) {
            out.push(*ip);
        }
    }
    if out.is_empty() {
        out.push(addresses.iter().copied().find(IpAddr::is_loopback).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }
    out
}

fn interfaces() -> Vec<IpAddr> {
    let up = |i: &if_addrs::Interface| !matches!(i.oper_status, if_addrs::IfOperStatus::Down | if_addrs::IfOperStatus::NotPresent);
    if_addrs::get_if_addrs().map(|list| list.iter().filter(|i| up(i)).map(if_addrs::Interface::ip).collect()).unwrap_or_default()
}

/// A TURN server: its client state and how it's reached.
struct Server {
    relay: turn::Relay,
    link: Link,
}

impl Server {
    fn deliver(&self, net: &Net, messages: impl IntoIterator<Item = Vec<u8>>) {
        for message in messages {
            self.link.send(net, self.relay.server, &message);
        }
    }

    /// Whether a datagram from `origin` is this server's.
    fn sent(&self, origin: Origin) -> bool {
        match origin {
            Origin::Udp(from) => !self.link.reliable() && from == self.relay.server,
            Origin::Relay(from) => self.link.reliable() && from == self.relay.server,
        }
    }
}

struct Gathered {
    candidates: Vec<Candidate>,
    complete: bool,
    /// Every TURN server reached; those allocated carry the relayed traffic.
    servers: Vec<Server>,
}

/// Runs `f` on every item at once, results in order: TURN streams connect side by side, so one slow
/// server doesn't spend the others' share of the deadline.
fn in_parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    std::thread::scope(|scope| {
        let f = &f;
        let handles: Vec<_> = items.iter().map(|item| scope.spawn(move || f(item))).collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    })
}

fn gather(net: &Net, settings: &Settings, deadline: Duration, stop: &dyn Fn() -> bool) -> Gathered {
    // Web's deadline bounds the whole offer, TURN connections included.
    let until = Instant::now() + deadline;
    let mut stuns: Vec<SocketAddr> = vec![];
    let mut turns: Vec<(SocketAddr, Via, String, &str, &str)> = vec![];
    for server in &settings.servers {
        for url in server.urls.iter().filter_map(|u| ice_url(u)) {
            match url {
                IceUrl::Stun(address) => stuns.extend(resolve(&address)),
                IceUrl::Turn(address, via) => {
                    let (Some(at), Some(username), Some(password)) = (resolve(&address), server.username.as_deref(), server.credential.as_deref()) else { continue };
                    let name = address.rsplit_once(':').map_or(address.as_str(), |(host, _)| host).trim_matches(['[', ']']).to_owned();
                    turns.push((at, via, name, username, password));
                }
            }
        }
    }
    let mut asked: Vec<([u8; 12], SocketAddr)> = stuns.iter().map(|to| (random::<12>(), *to)).collect();
    for (tid, to) in &asked {
        net.send(*to, &stun::binding(tid));
    }
    let connector = net.connector();
    let links = in_parallel(&turns, |(at, via, name, ..)| match via {
        Via::Udp => Some(Link::Udp),
        Via::Tcp => connector.connect(*at, None, until),
        Via::Tls => connector.connect(*at, Some(name.as_str()), until),
    });
    let mut servers: Vec<Server> = turns.iter().zip(links).filter_map(|((at, _, _, username, password), link)| Some(Server { relay: turn::Relay::new(*at, username, password).0, link: link? })).collect();
    for server in &servers {
        server.deliver(net, server.relay.unanswered());
    }
    let mut candidates = vec![];
    if !settings.relay {
        candidates.extend(host_ips(&interfaces()).into_iter().filter_map(|ip| Candidate::host(SocketAddr::new(ip, net.port(ip)?), "udp").ok()));
    }
    let mut resend = Instant::now() + STUN_RESEND;
    while (!asked.is_empty() || servers.iter().any(|s| !s.relay.settled())) && !stop() {
        let now = Instant::now();
        if now >= until {
            break;
        }
        if now >= resend {
            for (tid, to) in &asked {
                net.send(*to, &stun::binding(tid));
            }
            for server in servers.iter().filter(|s| !s.link.reliable() && !s.relay.settled()) {
                server.deliver(net, server.relay.unanswered());
            }
            resend = now + STUN_RESEND;
        }
        let Some((origin, data)) = net.recv(until.min(resend).saturating_duration_since(now).max(Duration::from_millis(1))) else { continue };
        let binding = match origin {
            Origin::Udp(from) => stun::mapped(&data).and_then(|(tid, mapped)| Some((asked.iter().position(|(t, to)| *t == tid && *to == from)?, from, mapped))),
            Origin::Relay(_) => None,
        };
        let Some((at, from, mapped)) = binding else {
            if let Some(server) = servers.iter_mut().find(|s| s.sent(origin)) {
                let mut out = vec![];
                server.relay.handle(&data, Instant::now(), &mut out);
                server.deliver(net, out);
            }
            continue;
        };
        asked.remove(at);
        let base = route(from).and_then(|ip| Some(SocketAddr::new(ip, net.port(ip)?)));
        if !settings.relay
            && let Some(base) = base
            && let Ok(candidate) = Candidate::server_reflexive(mapped, base, "udp")
        {
            candidates.push(candidate);
        }
    }
    let complete = asked.is_empty() && servers.iter().all(|s| s.relay.settled());
    for server in &servers {
        let Some(relayed) = server.relay.relayed else { continue };
        let ip = route(server.relay.server).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let base = SocketAddr::new(ip, net.port(ip).unwrap_or(0));
        candidates.extend(Candidate::relayed(relayed, base, "udp").ok());
        if !settings.relay {
            candidates.extend(server.relay.mapped.and_then(|mapped| Candidate::server_reflexive(mapped, base, "udp").ok()));
        }
    }
    Gathered { candidates, complete, servers }
}

/// Where a feed paints, and when it should let go.
pub struct Sink<'a> {
    pub pixels: &'a Pixels,
    pub shared: &'a Mutex<Shared>,
    pub stop: &'a AtomicBool,
    pub wake: &'a dyn Fn(),
}

impl Sink<'_> {
    /// The panel let go, or gave up waiting for a first frame.
    fn done(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.shared.lock().unwrap_or_else(|e| e.into_inner()).failed.is_some()
    }
}

#[derive(Debug, PartialEq)]
enum Ended {
    Done,
    Retry,
    Refused,
    Decoder(String),
}

/// Runs the WebRTC feed until the panel lets go, reconnecting as web's `readWebRtc` does; its
/// error is what the panel shows.
pub fn run(signal: &Signal, settings: &Settings, sink: &Sink) -> Result<(), String> {
    let mut deadline = GATHER;
    loop {
        match session(signal, settings, &mut deadline, sink) {
            Ended::Done => return Ok(()),
            Ended::Refused => return Err(super::STREAM_FAILED.to_owned()),
            Ended::Decoder(e) => return Err(e),
            Ended::Retry => {}
        }
        video::lost(sink.shared, Instant::now());
        (sink.wake)();
        let until = Instant::now() + RETRY;
        while Instant::now() < until {
            if sink.done() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn session(signal: &Signal, settings: &Settings, deadline: &mut Duration, sink: &Sink) -> Ended {
    let Some(net) = Net::open() else { return Ended::Retry };
    let gathered = gather(&net, settings, *deadline, &|| sink.done());
    if sink.done() {
        return Ended::Done;
    }
    let kinds: Vec<CandidateKind> = gathered.candidates.iter().map(Candidate::kind).collect();
    let mut servers = gathered.servers;
    let ended = if let Some(longer) = gather_longer(gathered.complete, &kinds, *deadline) {
        *deadline = longer;
        Ended::Retry
    } else if let Ok((mut peer, sdp)) = Peer::offer(Instant::now(), gathered.candidates) {
        let id = session_id();
        let ended = match signal.offer(&sdp, &id) {
            Offered::Answer(answer) if peer.answer(&answer).is_ok() => pump(&mut peer, &net, &mut servers, sink, deadline),
            Offered::Refused => Ended::Refused,
            _ => Ended::Retry,
        };
        signal.close(&id);
        ended
    } else {
        Ended::Retry
    };
    for server in servers.iter_mut().filter(|s| s.relay.relayed.is_some()) {
        let release = server.relay.release();
        server.deliver(&net, [release]);
    }
    ended
}

fn pump(peer: &mut Peer, net: &Net, servers: &mut [Server], sink: &Sink, deadline: &mut Duration) -> Ended {
    let mut routes: HashMap<SocketAddr, SocketAddr> = HashMap::new();
    let mut feed = Feed::default();
    let (mut asked, mut shown, mut connected) = (None::<Instant>, None::<Instant>, false);
    let mut out = vec![];
    loop {
        if sink.done() {
            return Ended::Done;
        }
        let now = Instant::now();
        if shown.is_some_and(|at| now - at >= STALL) {
            return Ended::Retry;
        }
        for server in servers.iter_mut().filter(|s| s.relay.relayed.is_some()) {
            server.relay.maintain(now, &mut out);
            server.deliver(net, out.drain(..));
        }
        let wait = match peer.poll() {
            Step::Send { source, destination, data } => {
                match servers.iter_mut().find(|s| s.relay.relayed == Some(source)) {
                    Some(server) => {
                        server.relay.send(destination, &data, now, &mut out);
                        server.deliver(net, out.drain(..));
                    }
                    None => net.send(destination, &data),
                }
                continue;
            }
            Step::Frame(unit, contiguous) => {
                let nals = h264::annexb_nals(&unit);
                let fresh = !feed.configured();
                match feed.unit(&nals) {
                    Ok(Some(frame)) => {
                        shown = Some(now);
                        video::paint(sink.pixels, sink.shared, sink.wake, frame.width, frame.height, frame.rgba);
                    }
                    Ok(None) => {}
                    Err(e) if fresh && !feed.configured() => return Ended::Decoder(e),
                    Err(_) => feed.reset(),
                }
                if (feed.waiting() || !contiguous) && asked.is_none_or(|at| now - at >= KEYFRAME_EVERY) {
                    asked = Some(now);
                    peer.keyframe();
                }
                continue;
            }
            Step::Connected => {
                connected = true;
                *deadline = GATHER;
                continue;
            }
            Step::Disconnected if !connected => return Ended::Retry,
            Step::Disconnected => continue,
            Step::Wait(at) => at,
        };
        let timeout = wait.saturating_duration_since(now).min(Duration::from_millis(50));
        if timeout.is_zero() {
            peer.tick(now);
            continue;
        }
        let Some((origin, data)) = net.recv(timeout) else {
            peer.tick(Instant::now());
            continue;
        };
        if let Some(server) = servers.iter_mut().find(|s| s.sent(origin)) {
            let relayed = server.relay.relayed;
            if let Some((from, payload)) = server.relay.handle(&data, Instant::now(), &mut out)
                && let Some(relayed) = relayed
            {
                peer.receive(Instant::now(), from, relayed, &payload);
            }
            server.deliver(net, out.drain(..));
        } else if let Origin::Udp(source) = origin {
            let destination = *routes.entry(source).or_insert_with(|| {
                let ip = route(source).unwrap_or(if source.is_ipv4() { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { IpAddr::V6(Ipv6Addr::LOCALHOST) });
                SocketAddr::new(ip, net.port(ip).unwrap_or(0))
            });
            peer.receive(Instant::now(), source, destination, &data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_settings_decode_as_web_reads_them() {
        let eas = json!({"streamSettings": {"transport": "webrtc", "iceServers": [{"urls": "stun:stun.example.com"}, {"urls": ["turn:turn.example.com:3478?transport=udp", "turns:turn.example.com"], "username": "u", "credential": "c"}], "iceTransportPolicy": "relay"}});
        let read = settings(&eas).unwrap();
        assert!(read.relay);
        assert_eq!(read.servers[0].urls, vec!["stun:stun.example.com"]);
        assert_eq!((read.servers[1].urls.len(), read.servers[1].username.as_deref(), read.servers[1].credential.as_deref()), (2, Some("u"), Some("c")));
        assert_eq!(settings(&json!({"stream": {"transport": "webrtc"}})), Some(Settings::default()), "serve-sim's own key, no servers");
        assert_eq!(settings(&json!({"streamSettings": null, "stream": {"transport": "webrtc"}})), Some(Settings::default()), "a null `streamSettings` falls through like `??`");
        assert_eq!(settings(&json!({"streamSettings": {"transport": "avcc"}, "stream": {"transport": "webrtc"}})), None, "a present `streamSettings` wins");
        assert_eq!(settings(&json!({"stream": {"transport": "webrtc", "iceTransportPolicy": "any"}})), None);
        assert_eq!(settings(&json!({"stream": {"transport": "webrtc", "iceServers": [{"urls": 3}]}})), None);
        assert_eq!(settings(&json!({"stream": {"transport": "webrtc", "iceServers": [{"urls": "stun:a", "username": null}]}})), None);
        assert_eq!(settings(&json!({"ok": true})), None);
    }

    #[test]
    fn ice_urls_name_their_server() {
        assert_eq!(ice_url("stun:stun.l.google.com:19302"), Some(IceUrl::Stun("stun.l.google.com:19302".into())));
        assert_eq!(ice_url("stun:stun.example.com"), Some(IceUrl::Stun("stun.example.com:3478".into())));
        assert_eq!(ice_url("stun:[2001:db8::1]"), Some(IceUrl::Stun("[2001:db8::1]:3478".into())));
        assert_eq!(ice_url("TURN:turn.example.com:5349?transport=udp"), Some(IceUrl::Turn("turn.example.com:5349".into(), Via::Udp)));
        assert_eq!(ice_url("turn:turn.example.com"), Some(IceUrl::Turn("turn.example.com:3478".into(), Via::Udp)));
        assert_eq!(ice_url("turn:turn.example.com?transport=tcp"), Some(IceUrl::Turn("turn.example.com:3478".into(), Via::Tcp)));
        assert_eq!(ice_url("turns:turn.example.com"), Some(IceUrl::Turn("turn.example.com:5349".into(), Via::Tls)));
        assert_eq!(ice_url("turns:turn.example.com:443?transport=tcp"), Some(IceUrl::Turn("turn.example.com:443".into(), Via::Tls)));
        assert_eq!(ice_url("turns:turn.example.com?transport=udp"), None, "TURN over DTLS");
        assert_eq!(ice_url("stun:"), None);
        assert_eq!(ice_url("http://example.com"), None);
    }

    #[test]
    fn gathering_waits_longer_only_without_a_reflexive_candidate() {
        let host = [CandidateKind::Host];
        assert_eq!(gather_longer(false, &host, GATHER), Some(Duration::from_secs(4)));
        assert_eq!(gather_longer(false, &host, Duration::from_secs(4)), None, "4 s is the bound; the offer goes as gathered");
        assert_eq!(gather_longer(false, &host, Duration::from_secs(3)), Some(Duration::from_secs(4)));
        assert_eq!(gather_longer(true, &host, GATHER), None, "every server answered");
        assert_eq!(gather_longer(false, &[CandidateKind::Host, CandidateKind::ServerReflexive], GATHER), None);
        assert_eq!(gather_longer(false, &[CandidateKind::Relayed], GATHER), None);
    }

    #[test]
    fn the_offer_and_answer_carry_what_serve_sim_reads() {
        assert_eq!(offer_body("v=0", "s-1"), json!({"type": "offer", "sdp": "v=0", "sessionId": "s-1", "codec": "h264"}));
        assert_eq!(answer_sdp(&json!({"type": "answer", "sdp": "v=0"})), Some("v=0"));
        assert_eq!(answer_sdp(&json!({"type": "offer", "sdp": "v=0"})), None);
        assert_eq!(answer_sdp(&json!({"type": "answer"})), None);
        let id = session_id();
        assert_eq!(id.len(), 36);
        assert_eq!(id.matches('-').count(), 4);
    }

    #[test]
    fn turn_streams_connect_side_by_side_and_keep_their_order() {
        // Every call waits for all three: one at a time, the first would never return.
        let all = std::sync::Barrier::new(3);
        let connected = in_parallel(&[1, 2, 3], |n| {
            all.wait();
            n * 10
        });
        assert_eq!(connected, vec![10, 20, 30]);
    }

    #[test]
    fn host_candidates_come_from_every_interface_as_a_browser_gathers_them() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let all = [ip("127.0.0.1"), ip("192.168.1.20"), ip("169.254.3.4"), ip("100.101.102.103"), ip("::1"), ip("fe80::1"), ip("2001:db8::20"), ip("fd00::5"), ip("192.168.1.20")];
        assert_eq!(host_ips(&all), vec![ip("192.168.1.20"), ip("100.101.102.103"), ip("2001:db8::20"), ip("fd00::5")], "no loopback, link-local or repeats; IPv6 too");
        assert_eq!(host_ips(&[ip("127.0.0.1"), ip("fe80::1")]), vec![ip("127.0.0.1")], "loopback when nothing else is up");
        assert_eq!(host_ips(&[]), vec![ip("127.0.0.1")]);
    }

    #[test]
    fn a_binding_response_names_the_mapped_address() {
        let tid = [7u8; 12];
        let request = stun::binding(&tid);
        assert_eq!(stun::parse(&request).map(|(kind, t, attrs)| (kind, t, attrs.len())), Some((0x0001, tid, 0)));
        let mapped = SocketAddr::from(([203, 0, 113, 5], 40000));
        let IpAddr::V4(ip) = mapped.ip() else { unreachable!() };
        let mut value = vec![0, 1];
        value.extend_from_slice(&(mapped.port() ^ (stun::COOKIE >> 16) as u16).to_be_bytes());
        value.extend_from_slice(&(u32::from(ip) ^ stun::COOKIE).to_be_bytes());
        let mut response = vec![0x01, 0x01, 0, 12];
        response.extend_from_slice(&stun::COOKIE.to_be_bytes());
        response.extend_from_slice(&tid);
        response.extend_from_slice(&[0x00, 0x20, 0, 8]);
        response.extend_from_slice(&value);
        assert_eq!(stun::mapped(&response), Some((tid, mapped)));
        assert_eq!(stun::mapped(&request), None, "a request isn't a response");
        assert_eq!(stun::mapped(&[0x80; 24]), None, "RTP isn't STUN");
    }

    /// The device's side: a str0m peer that answers the offer and sends H.264, as serve-sim does.
    fn device(offer: &str, host: SocketAddr, start: Instant) -> (Rtc, String) {
        let mut rtc = Rtc::builder().clear_codecs().enable_h264(true).build(start);
        rtc.add_local_candidate(Candidate::host(host, "udp").unwrap());
        let offer = str0m::change::SdpOffer::from_sdp_string(offer).unwrap();
        let answer = rtc.sdp_api().accept_offer(offer).unwrap();
        (rtc, answer.to_sdp_string())
    }

    #[test]
    fn frames_sent_over_webrtc_reach_the_decoder() {
        const CLIP: &[u8] = include_bytes!("../../../fixtures/h264/split-64x48.h264");
        let (here, there) = (SocketAddr::from(([10, 0, 0, 1], 5000)), SocketAddr::from(([10, 0, 0, 2], 6000)));
        let start = Instant::now();
        let (mut peer, offer) = Peer::offer(start, vec![Candidate::host(here, "udp").unwrap()]).unwrap();
        assert!(offer.contains("a=recvonly") && offer.contains("H264"), "a receive-only H.264 offer: {offer}");
        assert!(offer.contains(&format!("{} {} typ host", here.ip(), here.port())), "its candidate rides in the offer");
        let (mut remote, answer) = device(&offer, there, start);
        let mid = peer.mid;
        peer.answer(&answer).unwrap();

        let nals = h264::annexb_nals(CLIP);
        let idr = nals.iter().position(|nal| nal[0] & 0x1f == 5).unwrap();
        let keyframe: Vec<u8> = nals[..=idr].iter().flat_map(|nal| [&[0u8, 0, 0, 1][..], *nal].concat()).collect();
        let (mut now, mut sent, mut frames, mut connected) = (start, false, vec![], false);
        for _ in 0..20_000 {
            now += Duration::from_millis(1);
            peer.tick(now);
            let _ = remote.handle_input(Input::Timeout(now));
            loop {
                match peer.poll() {
                    Step::Send { source, destination, data } => remote.handle_input(Input::Receive(now, Receive { proto: Protocol::Udp, source, destination, contents: data.as_slice().try_into().unwrap() })).unwrap(),
                    Step::Frame(unit, _) => frames.push(unit),
                    Step::Connected => connected = true,
                    Step::Disconnected => panic!("the pair failed"),
                    Step::Wait(_) => break,
                }
            }
            loop {
                match remote.poll_output().unwrap() {
                    Output::Transmit(t) => peer.receive(now, t.source, t.destination, &Vec::<u8>::from(t.contents)),
                    Output::Event(Event::Connected) if !sent => {
                        let mut writer = remote.writer(mid).unwrap();
                        let pt = writer.payload_params().find(|p| p.spec().codec == str0m::format::Codec::H264).unwrap().pt();
                        writer.write(pt, now, str0m::media::MediaTime::from_90khz(0), keyframe.clone()).unwrap();
                        sent = true;
                    }
                    Output::Event(_) => {}
                    Output::Timeout(_) => break,
                }
            }
            if !frames.is_empty() {
                break;
            }
        }
        assert!(connected, "ICE and DTLS completed");
        let received = frames.first().expect("the keyframe arrived");
        assert_eq!(h264::annexb_nals(received), nals[..=idr].to_vec(), "the same NAL units, in Annex B");
        assert!(h264::is_key(&h264::annexb_nals(received)));
    }
}
