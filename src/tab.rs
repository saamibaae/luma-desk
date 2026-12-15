//! One invitation from an active session to the local tab picker. The
//! ephemeral listener closes as soon as a single dashboard authenticates.
use crate::{identity::token, ADMIN};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicU16, Ordering},
        mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tungstenite::{
    accept_hdr_with_config,
    handshake::server::{ErrorResponse, Request, Response},
    http::StatusCode,
    protocol::WebSocketConfig,
    Error, Message, WebSocket,
};

const INVITATION: Duration = Duration::from_secs(120);
const AUTH_TIMEOUT: Duration = Duration::from_secs(2);
const AUDIO_TIMEOUT: Duration = Duration::from_secs(5);
const CHECK: Duration = Duration::from_millis(25);
const BLOCK: usize = 480 * 2 * size_of::<f32>();
const MAX_DELAY: u16 = 500;

struct Control {
    stop: AtomicBool,
    delay: AtomicU16,
}

pub struct Tab {
    control: Arc<Control>,
    ready: Receiver<Receiver<Vec<u8>>>,
    waiting_until: Option<Instant>,
    thread: Option<JoinHandle<()>>,
}

impl Tab {
    pub fn listen(delay: u16) -> Result<(Self, Value)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .context("Could not open the local tab audio link")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let key = token();
        let proof = token();
        let invite = json!({"port": port, "key": key, "proof": proof});
        let deadline = Instant::now() + INVITATION;
        let control = Arc::new(Control {
            stop: AtomicBool::new(false),
            delay: AtomicU16::new(delay.min(MAX_DELAY)),
        });
        let state = control.clone();
        let (tx, ready) = sync_channel(1);
        let thread = thread::Builder::new()
            .name("local-tab-audio".into())
            .spawn(move || {
                while !state.stop.load(Ordering::Acquire) && Instant::now() < deadline {
                    let tcp = match listener.accept() {
                        Ok((tcp, peer)) if peer.ip() == Ipv4Addr::LOCALHOST => tcp,
                        Ok(_) => continue,
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            thread::park_timeout(CHECK);
                            continue;
                        }
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    };
                    // A rejected local attempt cannot spend the invitation.
                    let Some(ws) = authenticate(tcp, port, &key, deadline, &state) else {
                        continue;
                    };
                    drop(listener);
                    forward(ws, &proof, &tx);
                    return;
                }
            })?;
        Ok((
            Self {
                control,
                ready,
                waiting_until: Some(deadline),
                thread: Some(thread),
            },
            invite,
        ))
    }

    pub fn set_delay(&self, delay: u16) {
        self.control
            .delay
            .store(delay.min(MAX_DELAY), Ordering::Relaxed);
    }

    pub fn poll(&mut self) -> Result<Option<Receiver<Vec<u8>>>> {
        match self.ready.try_recv() {
            Ok(pcm) => {
                self.waiting_until = None;
                Ok(Some(pcm))
            }
            _ if self.waiting_until.is_some_and(|end| Instant::now() >= end) => {
                bail!("Tab sharing expired. Request it again on your phone.")
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => bail!("The local tab audio link closed."),
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn allowed(request: &Request, port: u16) -> bool {
    let exact = |name: &str, expected: &str| {
        let mut values = request.headers().get_all(name).iter();
        values
            .next()
            .is_some_and(|v| v.as_bytes() == expected.as_bytes())
            && values.next().is_none()
    };
    let uri = request.uri();
    uri.scheme().is_none()
        && uri.authority().is_none()
        && uri.path() == "/audio"
        && uri.query().is_none()
        && exact("host", &format!("127.0.0.1:{port}"))
        && exact("origin", &format!("http://127.0.0.1:{ADMIN}"))
}

// A socket timeout alone restarts on every read. Check the absolute deadline
// and cancellation between reads too, including inside a fragmented message.
struct Socket {
    tcp: TcpStream,
    state: Arc<Control>,
    deadline: Instant,
    streaming: bool,
}

fn timeout(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while !self.state.stop.load(Ordering::Acquire) && Instant::now() < self.deadline {
            match self.tcp.read(buf) {
                Err(e) if !self.streaming && timeout(&e) => continue,
                result => return result,
            }
        }
        Err(ErrorKind::ConnectionAborted.into())
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

#[allow(clippy::result_large_err)] // tungstenite's handshake callback requires ErrorResponse.
fn authenticate(
    tcp: TcpStream,
    port: u16,
    key: &str,
    expires: Instant,
    state: &Arc<Control>,
) -> Option<WebSocket<Socket>> {
    tcp.set_nonblocking(false).ok()?;
    tcp.set_nodelay(true).ok()?;
    tcp.set_read_timeout(Some(CHECK)).ok()?;
    tcp.set_write_timeout(Some(CHECK)).ok()?;
    let socket = Socket {
        tcp,
        state: state.clone(),
        deadline: expires.min(Instant::now() + AUTH_TIMEOUT),
        streaming: false,
    };
    let config = WebSocketConfig::default()
        .read_buffer_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(4096)
        .max_message_size(Some(BLOCK))
        .max_frame_size(Some(BLOCK));
    let callback = |req: &Request, response: Response| {
        if allowed(req, port) {
            Ok(response)
        } else {
            let mut denied = ErrorResponse::new(None);
            *denied.status_mut() = StatusCode::FORBIDDEN;
            Err(denied)
        }
    };
    let mut ws = accept_hdr_with_config(socket, callback, Some(config)).ok()?;
    match ws.read().ok()? {
        Message::Text(text) if text.as_str() == key && Instant::now() < ws.get_ref().deadline => {
            ws.get_mut().streaming = true;
            ws.get_mut().deadline = Instant::now() + AUDIO_TIMEOUT;
            Some(ws)
        }
        _ => None,
    }
}

fn valid_block(data: &[u8]) -> bool {
    data.len() == BLOCK
        && data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]]).is_finite())
}

fn forward(mut ws: WebSocket<Socket>, proof: &str, ready: &SyncSender<Receiver<Vec<u8>>>) {
    let (tx, rx) = sync_channel(2);
    let mut pending = Some(rx);
    let mut last = None;
    while !ws.get_ref().state.stop.load(Ordering::Acquire) {
        let delay = ws.get_ref().state.delay.load(Ordering::Relaxed);
        if last != Some(delay) {
            let message = json!({"delay":delay,"proof":proof}).to_string();
            if ws.send(Message::text(message)).is_err() {
                return;
            }
            last = Some(delay);
            if let Some(rx) = pending.take() {
                if ready.try_send(rx).is_err() {
                    return;
                }
            }
        }
        match ws.read() {
            Ok(Message::Binary(data)) if valid_block(&data) => {
                ws.get_mut().deadline = Instant::now() + AUDIO_TIMEOUT;
                // Backpressure cannot turn into seconds of buffered playback.
                if let Err(TrySendError::Disconnected(_)) = tx.try_send(data.to_vec()) {
                    return;
                }
            }
            Err(Error::Io(ref e)) if timeout(e) => continue,
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tungstenite::client::IntoClientRequest;

    fn request() -> Request {
        Request::builder()
            .uri("/audio")
            .header("Host", "127.0.0.1:12345")
            .header("Origin", format!("http://127.0.0.1:{ADMIN}"))
            .body(())
            .unwrap()
    }

    #[test]
    fn only_the_exact_dashboard_and_path_are_allowed() {
        assert!(allowed(&request(), 12345));
        assert!(!allowed(&request(), 12346));
        for name in ["host", "origin"] {
            let mut req = request();
            let value = req.headers_mut().remove(name).unwrap();
            assert!(!allowed(&req, 12345));
            req.headers_mut().append(name, value.clone());
            req.headers_mut().append(name, value);
            assert!(!allowed(&req, 12345));
        }
        let mut req = request();
        req.headers_mut()
            .insert("origin", "http://localhost:12345".parse().unwrap());
        assert!(!allowed(&req, 12345));
        for uri in ["/audio/", "/audio?key=abc", "http://localhost/audio"] {
            let mut req = request();
            *req.uri_mut() = uri.parse().unwrap();
            assert!(!allowed(&req, 12345));
        }
    }

    #[test]
    fn pcm_must_be_exact_and_finite() {
        let mut block = [0; BLOCK];
        assert!(valid_block(&block));
        assert!(!valid_block(&block[4..]));
        assert!(!valid_block(&[0; BLOCK + 4]));
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            block[BLOCK - 4..].copy_from_slice(&invalid.to_le_bytes());
            assert!(!valid_block(&block));
        }
    }

    fn connect(port: u16) -> WebSocket<TcpStream> {
        let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        tcp.set_read_timeout(Some(AUTH_TIMEOUT)).unwrap();
        tcp.set_write_timeout(Some(AUTH_TIMEOUT)).unwrap();
        let mut req = format!("ws://127.0.0.1:{port}/audio")
            .into_client_request()
            .unwrap();
        req.headers_mut().insert(
            "origin",
            format!("http://127.0.0.1:{ADMIN}").parse().unwrap(),
        );
        tungstenite::client(req, tcp).unwrap().0
    }

    #[test]
    fn local_link_requires_a_key_and_delivers_pcm_once() {
        let (mut tab, info) = Tab::listen(16).unwrap();
        let port = info["port"].as_u64().unwrap() as u16;
        assert_ne!(info["key"], info["proof"]);
        let mut denied = connect(port);
        denied.send(Message::text("incorrect")).unwrap();
        assert!(denied.read().is_err());
        assert!(tab.poll().unwrap().is_none());
        let mut ws = connect(port);
        ws.send(Message::text(info["key"].as_str().unwrap().to_owned()))
            .unwrap();
        for (requested, expected) in [(16, 16), (600, 500), (0, 0)] {
            tab.set_delay(requested);
            let msg = ws.read().unwrap();
            let reply: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            assert_eq!(reply, json!({"delay":expected, "proof":info["proof"]}));
        }
        let pcm = tab.poll().unwrap().unwrap();
        assert!(tab.poll().unwrap().is_none());
        ws.send(Message::binary(vec![0; BLOCK])).unwrap();
        assert_eq!(pcm.recv_timeout(AUTH_TIMEOUT).unwrap(), vec![0; BLOCK]);
        ws.send(Message::binary(vec![0; BLOCK - 1])).unwrap();
        assert!(matches!(
            pcm.recv_timeout(AUTH_TIMEOUT),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
        drop(tab);
        assert!(ws.read().is_err());
    }
}
