//! A local file handed to the preview browser the way web hands it a blob URL: served over
//! loopback at an unguessable path, so Chrome streams it (with ranges, so media seeks) instead
//! of taking the whole file as one `data:` URL string.

use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Files up to this size ride in the page as a `data:` URL; larger ones are served.
pub(super) const INLINE_LIMIT: u64 = 1024 * 1024;

pub(super) fn inline(size: u64) -> bool {
    size <= INLINE_LIMIT
}

/// The server for one file; it stops when this drops.
pub(super) struct Served {
    pub(super) url: String,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl Served {
    pub(super) fn start(path: &Path, mime: &'static str) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "Could not prepare file preview.")?;
        let addr = listener.local_addr().map_err(|_| "Could not prepare file preview.")?;
        let token = s5_net::uuid();
        let mut url = s5_net::url::Url::parse(&format!("http://{addr}/{token}/")).map_err(|_| "Could not prepare file preview.")?;
        let name = path.file_name().map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
        url.path_segments_mut().map_err(|_| "Could not prepare file preview.")?.pop_if_empty().push(&name);
        let (stop, file, prefix) = (Arc::new(AtomicBool::new(false)), path.to_path_buf(), format!("/{token}/"));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopped.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(stream) = stream {
                    let (file, prefix) = (file.clone(), prefix.clone());
                    std::thread::spawn(move || {
                        let _ = respond(stream, &file, mime, &prefix);
                    });
                }
            }
        });
        Ok(Self { url: url.to_string(), addr, stop })
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wakes the accept loop so it sees the stop.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }
}

/// The inclusive byte range a `Range: bytes=a-b` header asks for, within `len`; `Err` when it
/// can't be satisfied, `Ok(None)` for the whole file.
fn range(header: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else { return Ok(None) };
    let (start, end) = spec.split(',').next().unwrap_or("").split_once('-').ok_or(())?;
    let (start, end) = match (start.trim(), end.trim()) {
        ("", suffix) => {
            let n: u64 = suffix.parse().map_err(|_| ())?;
            (len.saturating_sub(n), len.checked_sub(1).ok_or(())?)
        }
        (start, "") => (start.parse().map_err(|_| ())?, len.checked_sub(1).ok_or(())?),
        (start, end) => (start.parse().map_err(|_| ())?, end.parse::<u64>().map_err(|_| ())?.min(len.saturating_sub(1))),
    };
    if start > end || start >= len { Err(()) } else { Ok(Some((start, end))) }
}

fn respond(mut stream: TcpStream, path: &Path, mime: &str, prefix: &str) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16 * 1024 {
        if stream.read(&mut byte)? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let mut request = lines.next().unwrap_or("").split(' ');
    let (method, target) = (request.next().unwrap_or(""), request.next().unwrap_or(""));
    let header = |name: &str| lines.clone().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()));
    let reply = |stream: &mut TcpStream, status: &str, extra: &str| write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\n{extra}\r\n");
    if !matches!(method, "GET" | "HEAD") || !target.starts_with(prefix) {
        return reply(&mut stream, "404 Not Found", "Content-Length: 0\r\n");
    }
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let (status, start, end) = match range(header("range"), len) {
        Ok(None) => ("200 OK", 0, len.saturating_sub(1)),
        Ok(Some((start, end))) => ("206 Partial Content", start, end),
        Err(()) => return reply(&mut stream, "416 Range Not Satisfiable", &format!("Content-Range: bytes */{len}\r\nContent-Length: 0\r\n")),
    };
    let count = if len == 0 { 0 } else { end - start + 1 };
    let ranged = if status.starts_with("206") { format!("Content-Range: bytes {start}-{end}/{len}\r\n") } else { String::new() };
    reply(&mut stream, status, &format!("Content-Type: {mime}\r\nContent-Length: {count}\r\nAccept-Ranges: bytes\r\n{ranged}"))?;
    if method == "GET" {
        file.seek(SeekFrom::Start(start))?;
        std::io::copy(&mut file.take(count), &mut stream)?;
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_files_are_served_with_ranges_and_small_ones_ride_inline() {
        assert!(inline(INLINE_LIMIT) && !inline(INLINE_LIMIT + 1), "FAILED: the threshold sits at a megabyte");
        assert!(!inline(50 * 1024 * 1024), "FAILED: a 50 MB PDF is never a data: URL");
        assert_eq!(range(None, 10), Ok(None));
        assert_eq!(range(Some("bytes=2-4"), 10), Ok(Some((2, 4))));
        assert_eq!(range(Some("bytes=7-"), 10), Ok(Some((7, 9))));
        assert_eq!(range(Some("bytes=-3"), 10), Ok(Some((7, 9))));
        assert_eq!(range(Some("bytes=5-99"), 10), Ok(Some((5, 9))));
        assert_eq!(range(Some("bytes=10-"), 10), Err(()));

        let dir = std::env::temp_dir().join(format!("s5-served-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip one.mp4");
        std::fs::write(&path, b"0123456789").unwrap();
        let served = Served::start(&path, "video/mp4").unwrap();
        assert!(served.url.starts_with("http://127.0.0.1:") && served.url.ends_with("/clip%20one.mp4"), "{}", served.url);
        let get = |path: &str, range: Option<&str>| {
            let url = s5_net::url::Url::parse(&served.url).unwrap();
            let mut stream = TcpStream::connect(served.addr).unwrap();
            let range = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
            write!(stream, "GET {} HTTP/1.1\r\nHost: x\r\n{range}\r\n", if path.is_empty() { url.path() } else { path }).unwrap();
            let mut out = String::new();
            stream.read_to_string(&mut out).unwrap();
            out
        };
        let whole = get("", None);
        assert!(whole.starts_with("HTTP/1.1 200") && whole.contains("Content-Type: video/mp4") && whole.ends_with("\r\n\r\n0123456789"), "{whole}");
        let part = get("", Some("bytes=3-5"));
        assert!(part.starts_with("HTTP/1.1 206") && part.contains("Content-Range: bytes 3-5/10") && part.ends_with("\r\n\r\n345"), "{part}");
        assert!(get("/guess/clip%20one.mp4", None).starts_with("HTTP/1.1 404"), "FAILED: only the token's path serves the file");
        drop(served);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
