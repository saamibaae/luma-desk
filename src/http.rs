//! Small HTTP/1.1 surface. One bounded request per socket, no proxy routing,
//! chunked requests, permissive CORS, or persistent sessions.
use crate::{app::App, lan::Lan, ADMIN, BOOT, HTTPS};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};
pub struct Reply(pub String, pub Vec<u8>);
impl Reply {
    pub fn str(mime: &str, s: &str) -> Self {
        Self(mime.to_owned(), s.as_bytes().to_vec())
    }
    pub fn json(v: Value) -> Self {
        Self::str("application/json", &v.to_string())
    }
}
pub struct Request {
    pub path: String,
    pub post: bool,
    pub json: Value,
    pub admin: String,
}
fn read(r: &mut impl Read, host: &str, origin: &str) -> Result<Request> {
    let mut buf = Vec::with_capacity(2048);
    let mut temp = [0; 2048];
    let mut parsed = [httparse::EMPTY_HEADER; 48];
    let n = loop {
        let got = r.read(&mut temp)?;
        ensure!(got != 0, "Incomplete");
        buf.extend_from_slice(&temp[..got]);
        ensure!(buf.len() <= 16384, "Headers too large");
        if let Some(pos) = buf.windows(4).position(|b| b == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let mut head = httparse::Request::new(&mut parsed);
    ensure!(head.parse(&buf[..n])?.is_complete(), "Incomplete headers");
    let path = head.path.context("No path")?.to_string();
    let mut admin = String::new();
    let mut length = None;
    let mut hosts = 0;
    let mut origins = 0;
    let mut json_body = false;
    ensure!(matches!(head.method, Some("GET" | "POST")), "Bad method");
    let post = head.method == Some("POST");
    for h in head.headers.iter() {
        let s = std::str::from_utf8(h.value)?.trim();
        match h.name.to_ascii_lowercase().as_str() {
            "host" => {
                ensure!(s.eq_ignore_ascii_case(host), "Host rejected");
                hosts += 1
            }
            "origin" => {
                ensure!(s == origin, "Origin rejected");
                origins += 1
            }
            "transfer-encoding" => anyhow::bail!("Unsupported transport"),
            "content-length" => {
                ensure!(length.is_none(), "Duplicate length");
                length = Some(s.parse::<usize>()?)
            }
            "content-type" => json_body = s.split(';').next() == Some("application/json"),
            "x-local-key" => admin = s.to_owned(),
            _ => {}
        }
    }
    let len = length.unwrap_or(0);
    ensure!(
        hosts == 1
            && len <= 160 * 1024
            && if post {
                origins == 1 && json_body && len > 0
            } else {
                len == 0
            },
        "Bad origin or body"
    );
    ensure!(buf.len() <= n + len, "Unexpected bytes");
    let read = buf.len();
    buf.resize(n + len, 0);
    r.read_exact(&mut buf[read..])?;
    let json = if post {
        serde_json::from_slice(&buf[n..])?
    } else {
        Value::Null
    };
    Ok(Request {
        path,
        post,
        json,
        admin,
    })
}
fn write(s: &mut impl Write, code: &str, response: Reply, admin: bool) -> Result<()> {
    let Reply(mime, bytes) = response;
    let attachment = if mime == "application/x-x509-ca-cert" {
        "Content-Disposition: attachment; filename=\"Luma-Desk.cer\"\r\n"
    } else {
        ""
    };
    // Only the local dashboard HTML can connect to the temporary tab relay.
    let tab = if admin && mime.starts_with("text/html") {
        " ws://127.0.0.1:*"
    } else {
        ""
    };
    write!(s,"HTTP/1.1 {code}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n{attachment}Cache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: same-origin\r\nContent-Security-Policy: default-src 'self'; connect-src 'self'{tab}; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; media-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; object-src 'none'\r\nPermissions-Policy: camera=(), microphone=(), geolocation=()\r\n\r\n",bytes.len())?;
    s.write_all(&bytes)?;
    s.flush()?;
    Ok(())
}
fn handle(
    mut s: impl Read + Write,
    app: &Arc<App>,
    lan: Option<&Lan>,
    peer: Ipv4Addr,
    port: u16,
) -> Result<()> {
    let host = match port {
        ADMIN => format!("127.0.0.1:{port}"),
        BOOT => format!("{}:{port}", lan.unwrap().ip),
        _ => format!("{}:{port}", app.host),
    };
    let origin = if port == HTTPS {
        format!("https://{host}")
    } else {
        format!("http://{host}")
    };
    let Ok(req) = read(&mut s, &host, &origin) else {
        return write(
            &mut s,
            "400 Bad Request",
            Reply::json(json!({"error":"Request rejected"})),
            false,
        );
    };
    let result = match port {
        ADMIN => app.local(req),
        BOOT => app.cert(req, lan.unwrap()),
        _ => app.remote(req, peer, lan.unwrap()),
    };
    match result {
        Ok(v) => write(&mut s, "200 OK", v, port == ADMIN),
        Err(e) => {
            let message = if port == ADMIN || crate::lab() {
                format!("{e:#}")
            } else {
                e.to_string()
            };
            write(
                &mut s,
                "403 Forbidden",
                Reply::json(json!({"error":message})),
                false,
            )
        }
    }
}
pub struct Server {
    addr: SocketAddrV4,
    stop: Arc<AtomicBool>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.addr.into(), Duration::from_millis(50));
    }
}
struct Slot(Arc<AtomicUsize>);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}
pub fn listen(app: Arc<App>, port: u16, lan: Option<Lan>) -> Result<Server> {
    let addr = SocketAddrV4::new(
        lan.as_ref().map(|l| l.ip).unwrap_or(Ipv4Addr::LOCALHOST),
        port,
    );
    let socket = TcpListener::bind(addr)
        .with_context(|| format!("Cannot bind {addr}. Is Luma Desk already open?"))?;
    let active = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    thread::spawn(move || {
        for conn in socket.incoming() {
            if signal.load(Ordering::Acquire) {
                break;
            }
            let Ok(s) = conn else { continue };
            let Ok(std::net::SocketAddr::V4(remote)) = s.peer_addr() else {
                continue;
            };
            let peer = *remote.ip();
            if !lan.as_ref().map_or(peer.is_loopback(), |l| l.allows(peer)) {
                continue;
            }
            if active
                .try_update(Ordering::AcqRel, Ordering::Relaxed, |v| {
                    (v < 10).then_some(v + 1)
                })
                .is_err()
            {
                continue;
            }
            let slot = Slot(active.clone());
            let app = app.clone();
            let lan = lan.clone();
            thread::spawn(move || {
                let _slot = slot;
                let _ = s.set_read_timeout(Some(Duration::from_secs(6)));
                let _ = s.set_write_timeout(Some(Duration::from_secs(6)));
                let _ = s.set_nodelay(true);
                if port == HTTPS {
                    if let Ok(tls) = rustls::ServerConnection::new(app.tls.clone()) {
                        let mut stream = rustls::StreamOwned::new(tls, s);
                        let _ = handle(&mut stream, &app, lan.as_ref(), peer, port);
                        stream.conn.send_close_notify();
                        let _ = stream.flush();
                    }
                } else {
                    let _ = handle(s, &app, lan.as_ref(), peer, port);
                }
            });
        }
    });
    Ok(Server { addr, stop })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_http() {
        let check = |x: &str| {
            read(
                &mut x.as_bytes(),
                "laptop.local:8443",
                "https://laptop.local:8443",
            )
            .is_ok()
        };
        assert!(check("GET / HTTP/1.1\r\nHost: laptop.local:8443\r\n\r\n"));
        assert!(!check("GET / HTTP/1.1\r\nHost: attacker.test\r\n\r\n"));
        assert!(!check("POST /offer HTTP/1.1\r\nHost: laptop.local:8443\r\nOrigin: https://attacker.test\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"));
        assert!(!check("POST /offer HTTP/1.1\r\nHost: laptop.local:8443\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"));
    }
}
