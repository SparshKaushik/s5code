//! The WebRTC feed's sockets: UDP over IPv4 and IPv6, and TURN servers' TCP or TLS streams, each
//! read on its own thread into one inbox the feed waits on.

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::turn;

/// How often a reader thread looks up to see whether the feed let go.
const POLL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Origin {
    Udp(SocketAddr),
    /// A TURN server's TCP or TLS stream, by the server's address.
    Relay(SocketAddr),
}

type Inbox = (Origin, Vec<u8>);

pub struct Net {
    v4: UdpSocket,
    v6: Option<UdpSocket>,
    inbox: Receiver<Inbox>,
    tx: Sender<Inbox>,
    closed: Arc<AtomicBool>,
}

impl Net {
    pub fn open() -> Option<Self> {
        let v4 = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        let v6 = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).ok();
        let (tx, inbox) = channel();
        let closed = Arc::new(AtomicBool::new(false));
        for socket in std::iter::once(&v4).chain(&v6) {
            let (socket, tx, closed) = (socket.try_clone().ok()?, tx.clone(), closed.clone());
            std::thread::spawn(move || read_udp(&socket, &tx, &closed));
        }
        Some(Self { v4, v6, inbox, tx, closed })
    }

    fn socket(&self, ip: IpAddr) -> Option<&UdpSocket> {
        if ip.is_ipv4() { Some(&self.v4) } else { self.v6.as_ref() }
    }

    /// The UDP port this feed uses for `ip`'s family.
    pub fn port(&self, ip: IpAddr) -> Option<u16> {
        Some(self.socket(ip)?.local_addr().ok()?.port())
    }

    pub fn send(&self, to: SocketAddr, data: &[u8]) {
        if let Some(socket) = self.socket(to.ip()) {
            let _ = socket.send_to(data, to);
        }
    }

    pub fn recv(&self, timeout: Duration) -> Option<Inbox> {
        self.inbox.recv_timeout(timeout).ok()
    }

    /// What opens TURN streams into this inbox, from any thread.
    pub fn connector(&self) -> Connector {
        Connector { tx: self.tx.clone(), closed: self.closed.clone() }
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

pub struct Connector {
    tx: Sender<Inbox>,
    closed: Arc<AtomicBool>,
}

impl Connector {
    /// A TURN server's TCP stream, wrapped in TLS for `turns:` (`tls` is the name it presents),
    /// its messages read into the inbox as `Origin::Relay(server)`. Nothing is tried past `until`.
    pub fn connect(&self, server: SocketAddr, tls: Option<&str>, until: Instant) -> Option<Link> {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let stream = TcpStream::connect_timeout(&server, left).ok()?;
        let _ = stream.set_nodelay(true);
        let reader = stream.try_clone().ok()?;
        let writer = match tls {
            None => Writer::Tcp(stream),
            Some(name) => {
                let name = rustls::pki_types::ServerName::try_from(name.to_owned()).ok()?;
                let mut conn = rustls::ClientConnection::new(tls_config(), name).ok()?;
                let mut stream = stream;
                flush_tls(&mut conn, &mut stream);
                Writer::Tls(Box::new(conn), stream)
            }
        };
        let writer = Arc::new(Mutex::new(writer));
        let (shared, tx, closed) = (writer.clone(), self.tx.clone(), self.closed.clone());
        std::thread::spawn(move || read_stream(server, reader, &shared, &tx, &closed));
        Some(Link::Stream(writer))
    }
}

fn read_udp(socket: &UdpSocket, tx: &Sender<Inbox>, closed: &AtomicBool) {
    let _ = socket.set_read_timeout(Some(POLL));
    let mut buf = vec![0u8; 2048];
    while !closed.load(Ordering::Relaxed) {
        // Errors include Windows' reset after an ICMP port-unreachable; the socket stays usable.
        if let Ok((n, from)) = socket.recv_from(&mut buf)
            && tx.send((Origin::Udp(from), buf[..n].to_vec())).is_err()
        {
            return;
        }
    }
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            let builder = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()));
            let builder = builder.with_safe_default_protocol_versions().expect("ring speaks TLS 1.2 and 1.3");
            Arc::new(builder.with_root_certificates(roots).with_no_client_auth())
        })
        .clone()
}

fn flush_tls(conn: &mut rustls::ClientConnection, stream: &mut TcpStream) {
    while conn.wants_write() {
        if conn.write_tls(stream).is_err() {
            break;
        }
    }
}

pub enum Writer {
    Tcp(TcpStream),
    Tls(Box<rustls::ClientConnection>, TcpStream),
}

/// How a TURN server is reached.
pub enum Link {
    Udp,
    Stream(Arc<Mutex<Writer>>),
}

impl Link {
    /// A stream delivers or fails on its own; UDP requests are resent until answered.
    pub fn reliable(&self) -> bool {
        matches!(self, Link::Stream(_))
    }

    pub fn send(&self, net: &Net, server: SocketAddr, data: &[u8]) {
        match self {
            Link::Udp => net.send(server, data),
            Link::Stream(writer) => {
                let Ok(mut writer) = writer.lock() else { return };
                match &mut *writer {
                    Writer::Tcp(stream) => {
                        let _ = stream.write_all(data);
                    }
                    Writer::Tls(conn, stream) => {
                        let _ = conn.writer().write_all(data);
                        flush_tls(conn, stream);
                    }
                }
            }
        }
    }
}

/// Reads a TURN stream, decrypting TLS under the writer's lock, and passes each message on.
fn read_stream(server: SocketAddr, mut reader: TcpStream, writer: &Mutex<Writer>, tx: &Sender<Inbox>, closed: &AtomicBool) {
    let _ = reader.set_read_timeout(Some(POLL));
    let (mut raw, mut buf) = (vec![0u8; 16 * 1024], vec![]);
    while !closed.load(Ordering::Relaxed) {
        let n = match reader.read(&mut raw) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => continue,
            Err(_) => return,
        };
        {
            let Ok(mut writer) = writer.lock() else { return };
            match &mut *writer {
                Writer::Tcp(_) => buf.extend_from_slice(&raw[..n]),
                Writer::Tls(conn, stream) => {
                    let mut incoming = &raw[..n];
                    while !incoming.is_empty() {
                        if conn.read_tls(&mut incoming).is_err() || conn.process_new_packets().is_err() {
                            return;
                        }
                    }
                    // Reads what's decrypted, then stops at WouldBlock with it appended.
                    let _ = conn.reader().read_to_end(&mut buf);
                    flush_tls(conn, stream);
                }
            }
        }
        for frame in turn::frames(&mut buf) {
            if tx.send((Origin::Relay(server), frame)).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_connects_only_inside_the_deadline() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let server = listener.local_addr().unwrap();
        let net = Net::open().unwrap();
        let connector = net.connector();
        assert!(connector.connect(server, None, Instant::now()).is_none(), "no time left, nothing tried");
        assert!(connector.connect(server, None, Instant::now() + Duration::from_secs(5)).is_some_and(|link| link.reliable()));
    }
}
