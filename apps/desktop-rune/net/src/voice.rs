//! Authenticated speech streaming, following the wire sequence used by openSpeechStream.
use crate::{Auth, Net, auth, transport::Incoming};
use serde_json::{Value, json};
use std::{
    io::ErrorKind,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tungstenite::{Message, client::connect_with_config, stream::MaybeTlsStream};

pub struct VoiceStream(mpsc::Sender<Command>);

enum Command {
    Audio(Vec<u8>),
    Finish,
}

impl VoiceStream {
    pub fn feed(&self, samples: &[f32]) {
        for chunk in samples.chunks(16_000) {
            let bytes = chunk
                .iter()
                .flat_map(|sample| sample.to_le_bytes())
                .collect();
            if self.0.send(Command::Audio(bytes)).is_err() {
                break;
            }
        }
    }

    pub fn finish(self) {
        let _ = self.0.send(Command::Finish);
    }
}

impl Net {
    pub fn voice_stream(&self, options: Value, cancelled: Arc<AtomicBool>) -> (u64, VoiceStream) {
        let id = super::next_id();
        let base = self.base_url.clone();
        let auth = self.auth.clone();
        let incoming = self.incoming_tx.clone();
        let wake = self.wake.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = stream(&base, &auth, options, &cancelled, &rx)
                .map_err(|message| json!({"message":message}));
            let _ = incoming.send(Incoming::Reply(id, result));
            wake();
        });
        (id, VoiceStream(tx))
    }
}

fn stream_url(base: &str, auth: &Auth) -> Result<url::Url, String> {
    let mut url = url::Url::parse(base).map_err(|e| e.to_string())?;
    url.set_path("/api/auth/websocket-ticket/media");
    url.set_query(None);
    url.set_fragment(None);
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(30))
        .build();
    let ticket = auth::send(auth, &agent, "POST", url.as_str(), |req| req.call())
        .map_err(auth::Failed::text)?
        .into_json::<Value>()
        .map_err(|e| e.to_string())?;
    let ticket = ticket["ticket"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or("The environment did not issue a voice ticket.")?;
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|_| "Invalid transcription URL.")?;
    url.set_path("/ws/voice");
    url.query_pairs_mut().append_pair("wsTicket", ticket);
    Ok(url)
}

fn stream(
    base: &str,
    auth: &Auth,
    options: Value,
    cancelled: &AtomicBool,
    commands: &mpsc::Receiver<Command>,
) -> Result<Value, String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("Dictation cancelled.".into());
    }
    let url = stream_url(base, auth)?;
    if cancelled.load(Ordering::Acquire) {
        return Err("Dictation cancelled.".into());
    }
    // Speech tickets are scoped to the issuing environment and never follow a redirect.
    let (mut socket, _) = connect_with_config(url.as_str(), None, 0)
        .map_err(|_| "Could not open the voice connection.")?;
    let tcp = match socket.get_mut() {
        MaybeTlsStream::Plain(tcp) => tcp,
        MaybeTlsStream::Rustls(tls) => &mut tls.sock,
        _ => return Err("Unsupported voice connection.".into()),
    };
    tcp.set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(|e| e.to_string())?;
    tcp.set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let check_cancelled = || {
        (!cancelled.load(Ordering::Acquire))
            .then_some(())
            .ok_or("Dictation cancelled.")
    };
    let mut send = |command, expected: &str| -> Result<Value, String> {
        check_cancelled()?;
        socket
            .send(command)
            .map_err(|_| "Could not send to the voice connection.")?;
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            check_cancelled()?;
            match socket.read() {
                Ok(Message::Text(text)) => {
                    let event: Value =
                        serde_json::from_str(&text).map_err(|_| "Invalid voice stream reply.")?;
                    if event["type"] == expected {
                        return Ok(event);
                    }
                    return Err(event["message"]
                        .as_str()
                        .unwrap_or("Unexpected voice stream reply.")
                        .into());
                }
                Ok(Message::Ping(_)) => {
                    socket.flush().map_err(|_| "The voice connection closed.")?
                }
                Ok(Message::Pong(_)) => {}
                Err(tungstenite::Error::Io(err))
                    if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                _ => return Err("The voice connection closed.".into()),
            }
        }
        Err("Live transcription stopped responding.".into())
    };

    send(
        Message::Text(json!({"type":"start", "options":options}).to_string()),
        "ready",
    )?;
    loop {
        check_cancelled()?;
        match commands.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::Audio(bytes)) => {
                send(Message::Binary(bytes), "update")?;
            }
            Ok(Command::Finish) => {
                return send(
                    Message::Text(json!({"type":"finish"}).to_string()),
                    "finished",
                );
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Dictation cancelled.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn streams_audio_only_after_a_media_ticket_and_ready_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut http, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut reader = BufReader::new(&http);
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                request.push(line);
            }
            assert!(request[0].starts_with("POST /api/auth/websocket-ticket/media "));
            assert!(
                request
                    .iter()
                    .any(|line| line.eq_ignore_ascii_case("Authorization: Bearer TEST\r\n"))
            );
            let body = r#"{"ticket":"media-test"}"#;
            write!(http, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            drop(http);
            let (tcp, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept_hdr(
                tcp,
                |request: &tungstenite::handshake::server::Request, reply| {
                    assert_eq!(request.uri(), "/ws/voice?wsTicket=media-test");
                    assert!(!request.headers().contains_key("authorization"));
                    Ok(reply)
                },
            )
            .unwrap();
            let start = ws.read().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(start.to_text().unwrap()).unwrap()["options"]["speechLanguage"],
                "en"
            );
            ws.send(Message::Text(r#"{"type":"ready"}"#.into()))
                .unwrap();
            assert_eq!(ws.read().unwrap().into_data(), 0.5f32.to_le_bytes());
            ws.send(Message::Text(
                r#"{"type":"update","revision":1,"text":null}"#.into(),
            ))
            .unwrap();
            assert_eq!(
                ws.read().unwrap().to_text().unwrap(),
                r#"{"type":"finish"}"#
            );
            ws.send(Message::Text(
                r#"{"type":"finished","text":"dictated"}"#.into(),
            ))
            .unwrap();
        });
        let (tx, rx) = mpsc::channel();
        let voice = VoiceStream(tx);
        voice.feed(&[0.5]);
        voice.finish();
        let result = stream(
            &base,
            &Auth::Bearer("TEST".into()),
            json!({"speechLanguage":"en"}),
            &AtomicBool::new(false),
            &rx,
        )
        .unwrap();
        assert_eq!(result["text"], "dictated");
        server.join().unwrap();
    }
}
