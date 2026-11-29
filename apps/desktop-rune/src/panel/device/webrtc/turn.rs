//! A TURN client over UDP (RFC 8656), enough for web's `iceTransportPolicy: "relay"`: one
//! allocation per server, a permission for each peer, and Send and Data indications.

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use md5::{Digest, Md5};

use super::{random, stun};

const ALLOCATE: u16 = 0x0003;
const REFRESH: u16 = 0x0004;
const CREATE_PERMISSION: u16 = 0x0008;
const SEND_INDICATION: u16 = 0x0016;
const DATA_INDICATION: u16 = 0x0017;
const SUCCESS: u16 = 0x0100;
const ERROR: u16 = 0x0110;

const USERNAME: u16 = 0x0006;
const MESSAGE_INTEGRITY: u16 = 0x0008;
const ERROR_CODE: u16 = 0x0009;
const LIFETIME: u16 = 0x000d;
const XOR_PEER_ADDRESS: u16 = 0x0012;
const DATA: u16 = 0x0013;
const REALM: u16 = 0x0014;
const NONCE: u16 = 0x0015;
const XOR_RELAYED_ADDRESS: u16 = 0x0016;
const REQUESTED_TRANSPORT: u16 = 0x0019;
const XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// RFC 8656's default allocation lifetime; refreshed at half of what the server grants.
const ALLOCATION_LIFETIME: u32 = 600;
/// Permissions last five minutes; refreshed a minute early.
const PERMISSION_REFRESH: Duration = Duration::from_secs(240);
const UDP: u8 = 17;

/// The long-term credential key (RFC 8489 §9.2.2): MD5 of `username:realm:password`.
pub fn key(username: &str, realm: &str, password: &str) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(&Md5::digest(format!("{username}:{realm}:{password}").as_bytes()));
    out
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key), data).as_ref().to_vec()
}

fn push(out: &mut Vec<u8>, kind: u16, value: &[u8]) {
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
    out.resize(out.len().next_multiple_of(4), 0);
}

/// A message with `attrs` and, given a key, MESSAGE-INTEGRITY over everything before it.
pub fn message(kind: u16, tid: &[u8; 12], attrs: &[u8], key: Option<&[u8]>) -> Vec<u8> {
    let length = attrs.len() + if key.is_some() { 24 } else { 0 };
    let mut out = Vec::with_capacity(20 + length);
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(length as u16).to_be_bytes());
    out.extend_from_slice(&stun::COOKIE.to_be_bytes());
    out.extend_from_slice(tid);
    out.extend_from_slice(attrs);
    if let Some(key) = key {
        let mac = hmac(key, &out);
        push(&mut out, MESSAGE_INTEGRITY, &mac);
    }
    out
}

/// An IPv4 address as an `XOR-` attribute's value; relays here are IPv4.
fn xor_address(address: SocketAddr) -> Option<Vec<u8>> {
    let IpAddr::V4(ip) = address.ip() else { return None };
    let mut out = vec![0, 1];
    out.extend_from_slice(&(address.port() ^ (stun::COOKIE >> 16) as u16).to_be_bytes());
    out.extend_from_slice(&(u32::from(ip) ^ stun::COOKIE).to_be_bytes());
    Some(out)
}

fn error_code(value: &[u8]) -> Option<u16> {
    (value.len() >= 4).then(|| u16::from(value[2] & 7) * 100 + u16::from(value[3]))
}

fn seconds(value: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(value.get(..4)?.try_into().ok()?))
}

/// One TURN server's allocation, from its first request until it's released.
pub struct Relay {
    pub server: SocketAddr,
    username: String,
    password: String,
    /// The key, realm and nonce once the server challenged the first request.
    auth: Option<([u8; 16], String, String)>,
    /// Requests awaiting their response, resent until answered and again with a fresh nonce.
    pending: Vec<([u8; 12], u16, Vec<u8>)>,
    pub relayed: Option<SocketAddr>,
    pub mapped: Option<SocketAddr>,
    pub failed: bool,
    permitted: Vec<(IpAddr, Instant)>,
    refresh_at: Option<Instant>,
}

impl Relay {
    /// A relay and its first Allocate request.
    pub fn new(server: SocketAddr, username: &str, password: &str) -> (Self, Vec<u8>) {
        let mut relay = Self {
            server,
            username: username.to_owned(),
            password: password.to_owned(),
            auth: None,
            pending: vec![],
            relayed: None,
            mapped: None,
            failed: false,
            permitted: vec![],
            refresh_at: None,
        };
        let mut attrs = vec![];
        push(&mut attrs, REQUESTED_TRANSPORT, &[UDP, 0, 0, 0]);
        let first = relay.request(ALLOCATE, attrs);
        (relay, first)
    }

    /// Allocated, or given up on.
    pub fn settled(&self) -> bool {
        self.relayed.is_some() || self.failed
    }

    fn request(&mut self, kind: u16, attrs: Vec<u8>) -> Vec<u8> {
        let tid = random::<12>();
        let bytes = self.sign(kind, &tid, &attrs);
        self.pending.push((tid, kind, attrs));
        bytes
    }

    fn sign(&self, kind: u16, tid: &[u8; 12], attrs: &[u8]) -> Vec<u8> {
        let Some((key, realm, nonce)) = &self.auth else { return message(kind, tid, attrs, None) };
        let mut all = vec![];
        push(&mut all, USERNAME, self.username.as_bytes());
        push(&mut all, REALM, realm.as_bytes());
        push(&mut all, NONCE, nonce.as_bytes());
        all.extend_from_slice(attrs);
        message(kind, tid, &all, Some(key))
    }

    /// The requests still unanswered, to send again.
    pub fn unanswered(&self) -> Vec<Vec<u8>> {
        self.pending.iter().map(|(tid, kind, attrs)| self.sign(*kind, tid, attrs)).collect()
    }

    /// A datagram from the server: what it relays from a peer, if anything. Requests it calls for
    /// (a challenge answered, a stale nonce renewed) go to `out`.
    pub fn handle(&mut self, data: &[u8], now: Instant, out: &mut Vec<Vec<u8>>) -> Option<(SocketAddr, Vec<u8>)> {
        let (kind, tid, attrs) = stun::parse(data)?;
        let find = |key: u16| attrs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
        if kind == DATA_INDICATION {
            return Some((stun::address(find(XOR_PEER_ADDRESS)?, true)?, find(DATA)?.to_vec()));
        }
        let at = self.pending.iter().position(|(t, ..)| *t == tid)?;
        let (_, method, sent) = self.pending.remove(at);
        if kind == method | SUCCESS {
            let lifetime = find(LIFETIME).and_then(seconds).unwrap_or(ALLOCATION_LIFETIME);
            match method {
                ALLOCATE => {
                    self.relayed = find(XOR_RELAYED_ADDRESS).and_then(|v| stun::address(v, true));
                    self.mapped = find(XOR_MAPPED_ADDRESS).and_then(|v| stun::address(v, true));
                    self.failed = self.relayed.is_none();
                    self.refresh_at = Some(now + Duration::from_secs(u64::from(lifetime / 2)));
                }
                REFRESH => self.refresh_at = Some(now + Duration::from_secs(u64::from(lifetime / 2))),
                _ => {}
            }
        } else if kind == method | ERROR {
            let text = |key: u16| find(key).and_then(|v| std::str::from_utf8(v).ok()).map(str::to_owned);
            match (find(ERROR_CODE).and_then(error_code), text(NONCE)) {
                (Some(401), Some(nonce)) if self.auth.is_none() => {
                    let realm = text(REALM).unwrap_or_default();
                    self.auth = Some((key(&self.username, &realm, &self.password), realm, nonce));
                    out.push(self.request(method, sent));
                }
                (Some(438), Some(nonce)) if self.auth.is_some() => {
                    if let Some(auth) = self.auth.as_mut() {
                        auth.2 = nonce;
                    }
                    out.push(self.request(method, sent));
                }
                _ if method == ALLOCATE => self.failed = true,
                _ => {}
            }
        }
        None
    }

    /// Wraps a datagram for `peer` in a Send indication, after asking for the peer's permission.
    pub fn send(&mut self, peer: SocketAddr, data: &[u8], now: Instant, out: &mut Vec<Vec<u8>>) {
        let Some(address) = xor_address(peer) else { return };
        if !self.permitted.iter().any(|(ip, _)| *ip == peer.ip()) {
            self.permitted.push((peer.ip(), now));
            out.push(self.permission(&address));
        }
        let mut attrs = vec![];
        push(&mut attrs, XOR_PEER_ADDRESS, &address);
        push(&mut attrs, DATA, data);
        out.push(message(SEND_INDICATION, &random::<12>(), &attrs, None));
    }

    fn permission(&mut self, address: &[u8]) -> Vec<u8> {
        let mut attrs = vec![];
        push(&mut attrs, XOR_PEER_ADDRESS, address);
        self.request(CREATE_PERMISSION, attrs)
    }

    /// Refreshes the allocation and the permissions before they lapse.
    pub fn maintain(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
        if self.refresh_at.is_some_and(|at| at <= now) {
            self.refresh_at = None;
            let mut attrs = vec![];
            push(&mut attrs, LIFETIME, &ALLOCATION_LIFETIME.to_be_bytes());
            out.push(self.request(REFRESH, attrs));
        }
        let due: Vec<IpAddr> = self.permitted.iter().filter(|(_, at)| now.duration_since(*at) >= PERMISSION_REFRESH).map(|(ip, _)| *ip).collect();
        for ip in due {
            if let Some(entry) = self.permitted.iter_mut().find(|(i, _)| *i == ip) {
                entry.1 = now;
            }
            if let Some(address) = xor_address(SocketAddr::new(ip, 0)) {
                out.push(self.permission(&address));
            }
        }
    }

    /// Releases the allocation: a Refresh with no lifetime left.
    pub fn release(&mut self) -> Vec<u8> {
        let mut attrs = vec![];
        push(&mut attrs, LIFETIME, &0u32.to_be_bytes());
        self.request(REFRESH, attrs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(kind: u16, tid: [u8; 12], attrs: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut body = vec![];
        for (key, value) in attrs {
            push(&mut body, *key, value);
        }
        message(kind, &tid, &body, None)
    }

    fn tid_of(request: &[u8]) -> [u8; 12] {
        request[8..20].try_into().unwrap()
    }

    #[test]
    fn the_long_term_key_and_integrity_match_the_rfc() {
        let key = key("user", "example.org", "secret");
        assert_eq!(key.iter().map(|b| format!("{b:02x}")).collect::<String>(), "a9832fed4a7567b40e43443f9f30c272");
        assert_eq!(hmac(&key, b"abc").iter().map(|b| format!("{b:02x}")).collect::<String>(), "acb1092cac56e864bb2adbccf1312b27067b91b3");
        let signed = message(0x0003, &[1; 12], &[], Some(&key));
        assert_eq!(u16::from_be_bytes([signed[2], signed[3]]), 24, "the length counts MESSAGE-INTEGRITY");
        let mut covered = signed[..20].to_vec();
        covered[2..4].copy_from_slice(&24u16.to_be_bytes());
        assert_eq!(&signed[24..], hmac(&key, &covered).as_slice(), "the HMAC covers the header with that length");
    }

    #[test]
    fn an_allocation_answers_its_challenge_and_reads_the_relayed_address() {
        let server = SocketAddr::from(([198, 51, 100, 1], 3478));
        let (mut relay, first) = Relay::new(server, "user", "secret");
        let (kind, _, attrs) = stun::parse(&first).unwrap();
        assert_eq!((kind, attrs.iter().map(|(k, _)| *k).collect::<Vec<_>>()), (ALLOCATE, vec![REQUESTED_TRANSPORT]), "the first request is unauthenticated");
        let now = Instant::now();
        let mut out = vec![];
        let challenge = reply(ALLOCATE | ERROR, tid_of(&first), &[(ERROR_CODE, vec![0, 0, 4, 1]), (REALM, b"example.org".to_vec()), (NONCE, b"n-1".to_vec())]);
        assert_eq!(relay.handle(&challenge, now, &mut out), None);
        let [second] = out.as_slice() else { panic!("one retried request: {out:?}") };
        let (kind, _, attrs) = stun::parse(second).unwrap();
        let keys: Vec<u16> = attrs.iter().map(|(k, _)| *k).collect();
        assert_eq!((kind, keys), (ALLOCATE, vec![USERNAME, REALM, NONCE, REQUESTED_TRANSPORT, MESSAGE_INTEGRITY]));
        assert!(!relay.settled());

        let (relayed, mapped) = (SocketAddr::from(([198, 51, 100, 1], 50000)), SocketAddr::from(([203, 0, 113, 9], 41000)));
        let ok = reply(ALLOCATE | SUCCESS, tid_of(second), &[(XOR_RELAYED_ADDRESS, xor_address(relayed).unwrap()), (XOR_MAPPED_ADDRESS, xor_address(mapped).unwrap()), (LIFETIME, 600u32.to_be_bytes().to_vec())]);
        let mut out = vec![];
        relay.handle(&ok, now, &mut out);
        assert!(out.is_empty());
        assert_eq!((relay.relayed, relay.mapped, relay.settled()), (Some(relayed), Some(mapped), true));
        assert!(relay.unanswered().is_empty());

        relay.maintain(now + Duration::from_secs(299), &mut out);
        assert!(out.is_empty(), "nothing is due yet");
        relay.maintain(now + Duration::from_secs(300), &mut out);
        assert_eq!(out.len(), 1, "the allocation refreshes at half its lifetime");
        assert_eq!(stun::parse(&out[0]).unwrap().0, REFRESH);
    }

    #[test]
    fn a_stale_nonce_is_renewed_and_a_refusal_fails_the_allocation() {
        let server = SocketAddr::from(([198, 51, 100, 1], 3478));
        let (mut relay, first) = Relay::new(server, "user", "secret");
        let mut out = vec![];
        relay.handle(&reply(ALLOCATE | ERROR, tid_of(&first), &[(ERROR_CODE, vec![0, 0, 4, 1]), (REALM, b"r".to_vec()), (NONCE, b"n-1".to_vec())]), Instant::now(), &mut out);
        let second = out.pop().unwrap();
        relay.handle(&reply(ALLOCATE | ERROR, tid_of(&second), &[(ERROR_CODE, vec![0, 0, 4, 38]), (NONCE, b"n-2".to_vec())]), Instant::now(), &mut out);
        let third = out.pop().expect("retried with the new nonce");
        let (_, _, attrs) = stun::parse(&third).unwrap();
        assert_eq!(attrs.iter().find(|(k, _)| *k == NONCE).map(|(_, v)| *v), Some(&b"n-2"[..]));
        relay.handle(&reply(ALLOCATE | ERROR, tid_of(&third), &[(ERROR_CODE, vec![0, 0, 4, 1]), (NONCE, b"n-3".to_vec())]), Instant::now(), &mut out);
        assert!(out.is_empty() && relay.failed, "a second challenge means the credential is wrong");
    }

    #[test]
    fn peers_get_a_permission_then_send_indications_and_data_comes_back() {
        let (mut relay, _) = Relay::new(SocketAddr::from(([198, 51, 100, 1], 3478)), "u", "p");
        let peer = SocketAddr::from(([203, 0, 113, 20], 7000));
        let now = Instant::now();
        let mut out = vec![];
        relay.send(peer, b"hello", now, &mut out);
        let kinds: Vec<u16> = out.iter().map(|m| stun::parse(m).unwrap().0).collect();
        assert_eq!(kinds, vec![CREATE_PERMISSION, SEND_INDICATION]);
        let (_, _, attrs) = stun::parse(&out[1]).unwrap();
        assert_eq!(attrs.iter().find(|(k, _)| *k == XOR_PEER_ADDRESS).and_then(|(_, v)| stun::address(v, true)), Some(peer));
        assert_eq!(attrs.iter().find(|(k, _)| *k == DATA).map(|(_, v)| *v), Some(&b"hello"[..]));
        out.clear();
        relay.send(peer, b"again", now, &mut out);
        assert_eq!(out.len(), 1, "one permission per peer address");
        out.clear();
        relay.maintain(now + PERMISSION_REFRESH, &mut out);
        assert_eq!(out.iter().map(|m| stun::parse(m).unwrap().0).collect::<Vec<_>>(), vec![CREATE_PERMISSION], "permissions refresh before they lapse");

        let data = reply(DATA_INDICATION, [9; 12], &[(XOR_PEER_ADDRESS, xor_address(peer).unwrap()), (DATA, b"video".to_vec())]);
        assert_eq!(relay.handle(&data, now, &mut vec![]), Some((peer, b"video".to_vec())));
    }
}
