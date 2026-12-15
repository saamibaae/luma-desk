use crate::{
    http::{self, Reply, Request, Server},
    identity::*,
    lab,
    lan::{self, Advert, Lan},
    tray,
    worker::{ffmpeg, Active},
    BOOT, HTTPS,
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use passkey_auth::PasskeyCredential;
use serde_json::{json, Value};
use std::{
    net::Ipv4Addr,
    path::PathBuf,
    sync::{Arc, Mutex},
};

struct Hosting {
    lan: Lan,
    _tls: Server,
    _mdns: Option<Advert>,
    _boot: Server,
}
struct Pending {
    credential: PasskeyCredential,
    binding: String,
    peer: Ipv4Addr,
    code: String,
}
#[derive(Default)]
struct Access {
    setup: Option<Once<String>>,
    pending: Option<Once<Pending>>,
    ceremony: Option<Once<Ceremony>>,
    grant: Option<Once<()>>,
    active: Option<Active>,
}
struct State {
    identity: Identity,
    hosting: Option<Hosting>,
    access: Access,
    notice: String,
}
pub struct App {
    pub host: String,
    pub secret: String,
    pub tls: Arc<rustls::ServerConfig>,
    dir: PathBuf,
    state: Mutex<State>,
}
fn asset(path: &str, admin: bool) -> Result<Reply> {
    let (mime, body) = match (path, admin) {
        ("/", true) => ("text/html", include_str!("../web/admin.html")),
        ("/admin.js", true) => ("text/javascript", include_str!("../web/admin.js")),
        ("/", false) => ("text/html", include_str!("../web/index.html")),
        ("/phone.js", false) => ("text/javascript", include_str!("../web/phone.js")),
        ("/style.css", _) => ("text/css", include_str!("../web/style.css")),
        ("/logo.svg", _) => ("image/svg+xml", include_str!("../web/logo.svg")),
        _ => bail!("Page unavailable"),
    };
    Ok(Reply::str(&format!("{mime}; charset=utf-8"), body))
}
fn qr(url: &str) -> Result<String> {
    let svg = qrcode::QrCode::new(url.as_bytes())?
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(228, 228)
        .build();
    Ok(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(svg)
    ))
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().context("Missing field")
}
fn networks() -> Result<Vec<Lan>> {
    if lab() {
        Ok(vec![Lan {
            id: "lab".into(),
            name: "Loopback test".into(),
            ip: Ipv4Addr::LOCALHOST,
            bits: 8,
        }])
    } else {
        lan::networks()
    }
}
impl App {
    pub fn online(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.hosting.is_some())
    }
    pub fn new(dir: PathBuf) -> Result<Arc<Self>> {
        let host = "laptop.local".to_string();
        let id = Identity::load(&dir, &host)?;
        Ok(Arc::new(Self {
            host,
            secret: token(),
            tls: id.tls()?,
            dir,
            state: Mutex::new(State {
                identity: id,
                hosting: None,
                access: Access::default(),
                notice: String::new(),
            }),
        }))
    }
    pub fn refresh(self: &Arc<Self>) {
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        let result = (|| -> Result<()> {
            let Some(id) = st.identity.profile.clone() else {
                return Ok(());
            };
            let net = networks()?.into_iter().find(|l| l.id == id);
            if st.hosting.as_ref().map(|h| &h.lan) == net.as_ref() && net.is_some() {
                return Ok(());
            }
            st.access = Access::default();
            st.hosting = None;
            tray::status(false, false);
            let l = net.context("Waiting for the selected Private network")?;
            let tls = http::listen(self.clone(), HTTPS, Some(l.clone()))?;
            let boot = http::listen(self.clone(), BOOT, Some(l.clone()))?;
            let md = if lab() {
                None
            } else {
                Some(l.announce(&self.host, HTTPS)?)
            };
            st.hosting = Some(Hosting {
                lan: l,
                _tls: tls,
                _boot: boot,
                _mdns: md,
            });
            tray::status(true, false);
            Ok(())
        })();
        if let Err(e) = result {
            st.access = Access::default();
            st.hosting = None;
            st.notice = e.to_string();
            tray::status(false, false)
        } else {
            st.notice.clear()
        }
    }
    pub fn disconnect(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.access = Access::default();
            tray::status(s.hosting.is_some(), false);
        }
    }
    pub fn check_worker(&self) -> bool {
        if let Ok(mut s) = self.state.lock() {
            if s.access.active.is_some() && !s.hosting.as_ref().is_some_and(|h| h.lan.current()) {
                s.access = Access::default();
                s.hosting = None;
                tray::status(false, false);
            }
            if s.access.active.as_mut().is_some_and(Active::done) {
                s.access.active = None;
                tray::status(s.hosting.is_some(), false);
            }
            return s.access.active.is_some();
        }
        false
    }
    pub fn cert(&self, r: Request, l: &Lan) -> Result<Reply> {
        let s = self.state.lock().unwrap();
        ensure!(
            !r.post
                && s.hosting.as_ref().is_some_and(|h| &h.lan == l)
                && s.access
                    .setup
                    .as_ref()
                    .is_some_and(|p| p.alive(600) && r.path == format!("/{}.cer", p.value)),
            "Setup has expired"
        );
        Ok(Reply(
            "application/x-x509-ca-cert".into(),
            s.identity.ca.clone(),
        ))
    }
    pub fn local(self: &Arc<Self>, r: Request) -> Result<Reply> {
        if !r.post {
            return asset(&r.path, true);
        }
        ensure!(r.admin == self.secret, "Reopen the panel from the tray");
        let mut s = self.state.lock().unwrap();
        let mut response = json!({"ok":true});
        match r.path.as_str() {
            "/status" => {
                let selected = s.identity.profile.clone();
                if s.hosting.as_ref().is_some_and(|h| !h.lan.current()) {
                    s.hosting = None;
                    s.access = Access::default();
                    s.notice = "Home network unavailable. Reconnect to your saved network.".into();
                    tray::status(false, false)
                }
                let address = s.hosting.as_ref().map(|h| h.lan.ip);
                let nets: Vec<_> = networks()?
                    .into_iter()
                    .map(|l| json!({"id":l.id,"name":l.name,"ip":l.ip}))
                    .collect();
                response = json!({"networks":nets,"profile":selected,"address":address,"notice":s.notice,
 "remote":format!("https://{}:{HTTPS}/",self.host),"fingerprint":fingerprint(&s.identity.ca),"expires":s.identity.expires,
 "paired":s.identity.credential.is_some(),"peer":s.access.active.as_ref().map(|a|a.peer),
 "ffmpeg":ffmpeg().is_ok(),"lab":lab()});
                if let Some(p) = s.access.pending.as_ref().filter(|p| p.alive(120)) {
                    response["pending"] = json!({"peer":p.value.peer,"code":p.value.code})
                }
                if let (Some(ip), Some(t)) =
                    (address, s.access.setup.as_ref().filter(|t| t.alive(600)))
                {
                    let cert = format!("http://{ip}:{BOOT}/{}.cer", t.value);
                    let pair = format!("https://{}:{HTTPS}/#pair={}", self.host, t.id);
                    response["setup"] =
                        json!({"cert":qr(&cert)?,"pair":qr(&pair)?,"pairUrl":pair,"certUrl":cert});
                }
            }
            "/enable" => {
                let id = field(&r.json, "id")?;
                ensure!(
                    networks()?.iter().any(|l| l.id == id),
                    "Choose a Private network"
                );
                let mut next = s.identity.clone();
                next.profile = Some(id.into());
                next.save(&self.dir)?;
                s.identity = next;
                drop(s);
                self.refresh();
                return Ok(Reply::json(response));
            }
            "/stop" => {
                s.access = Access::default();
                tray::status(s.hosting.is_some(), false);
            }
            "/disable" => {
                s.access = Access::default();
                s.hosting = None;
                tray::status(false, false);
                s.identity.profile = None;
                s.identity.save(&self.dir)?;
            }
            "/setup" => {
                ensure!(
                    s.hosting.is_some() && s.identity.credential.is_none(),
                    "Enable your home network or revoke the previous pairing first"
                );
                s.access = Access::default();
                s.access.setup = Some(Once::new(Ipv4Addr::LOCALHOST, token()));
            }
            "/approve" => {
                let p = s.access.pending.take().context("No pending phone")?;
                ensure!(
                    p.alive(120) && p.value.code == field(&r.json, "code")?,
                    "Phone code changed or expired"
                );
                let mut next = s.identity.clone();
                next.credential = Some(p.value.credential);
                next.binding = Some(p.value.binding);
                next.save(&self.dir)?;
                s.identity = next;
                s.access = Access::default();
            }
            "/revoke" => {
                s.access = Access::default();
                s.identity.credential = None;
                s.identity.binding = None;
                s.identity.user = token();
                s.identity.save(&self.dir)?;
                tray::status(s.hosting.is_some(), false);
            }
            _ => bail!("Unknown action"),
        }
        Ok(Reply::json(response))
    }
    pub fn remote(&self, r: Request, peer: Ipv4Addr, l: &Lan) -> Result<Reply> {
        if !r.post {
            return asset(&r.path, false);
        }
        ensure!(l.allows(peer) && l.current(), "Recheck your home network");
        let mut s = self.state.lock().unwrap();
        ensure!(
            s.hosting.as_ref().is_some_and(|h| &h.lan == l),
            "Listener off"
        );
        let v = &r.json;
        let wa = verifier(&self.host, &format!("https://{}:{HTTPS}", self.host));
        let binding = field(v, "binding")?;
        ensure!(binding.len() == 43, "Re-pair this browser");
        let hash = fingerprint(binding.as_bytes());
        let known = s.identity.binding.as_ref() == Some(&hash) && s.identity.credential.is_some();
        let result = match r.path.as_str() {
            "/api/paired" => json!({"paired":known}),
            "/api/register" => {
                let key = field(v, "pair")?;
                ensure!(
                    s.identity.credential.is_none()
                        && s.access
                            .setup
                            .as_ref()
                            .is_some_and(|p| p.alive(600) && p.id == key),
                    "Open a new pairing code on your laptop"
                );
                let (options, state) =
                    wa.start_registration(s.identity.user.as_bytes(), "Owner", "Luma Desk", &[]);
                let once = Once::new(peer, Ceremony::Register(state));
                let reply = json!({"id":once.id,"options":options});
                s.access.ceremony = Some(once);
                reply
            }
            "/api/login" => {
                ensure!(known, "This browser needs pairing");
                let (options, state) = wa.start_authentication_with_creds_for_user(
                    s.identity.user.as_bytes(),
                    std::slice::from_ref(s.identity.credential.as_ref().unwrap()),
                );
                let once = Once::new(peer, Ceremony::Login(state));
                let reply = json!({"id":once.id,"options":options});
                s.access.ceremony = Some(once);
                reply
            }
            "/api/finish" => {
                let state = Once::take(&mut s.access.ceremony, field(v, "id")?, peer, 90)?;
                match state {
                    Ceremony::Register(state) => {
                        ensure!(
                            s.identity.credential.is_none()
                                && s.access.setup.as_ref().is_some_and(|p| p.alive(600)),
                            "Pairing expired"
                        );
                        let credential = wa
                            .finish_registration(
                                &state,
                                &serde_json::from_value(v["response"].clone())?,
                            )
                            .map_err(|_| anyhow::anyhow!("Passkey creation failed"))?;
                        let code = token()[..7].to_owned();
                        let reply = json!({"code":code});
                        s.access.setup = None;
                        s.access.pending = Some(Once::new(
                            peer,
                            Pending {
                                credential,
                                binding: hash,
                                peer,
                                code,
                            },
                        ));
                        reply
                    }
                    Ceremony::Login(state) => {
                        ensure!(known, "Browser pairing revoked");
                        let mut next = s.identity.clone();
                        let c = next.credential.as_mut().unwrap();
                        let out = wa
                            .finish_authentication(
                                &state,
                                &serde_json::from_value(v["response"].clone())?,
                                c,
                            )
                            .map_err(|_| anyhow::anyhow!("Verification failed"))?;
                        c.counter = out.new_counter;
                        c.backup_state = Some(out.backup_state);
                        c.backup_eligible = Some(out.backup_eligible);
                        next.save(&self.dir)?;
                        s.identity = next;
                        let grant = Once::new(peer, ());
                        let reply = json!({"grant":grant.id});
                        s.access.grant = Some(grant);
                        reply
                    }
                }
            }
            "/api/offer" => {
                ensure!(known, "Browser pairing revoked");
                Once::take(&mut s.access.grant, field(v, "grant")?, peer, 25)?;
                if s.access.active.as_mut().is_some_and(|a| !a.done()) {
                    bail!("A session is already running. Disconnect it first.")
                }
                let (active, answer) = Active::launch(&ffmpeg()?, l.ip, peer, field(v, "sdp")?)?;
                s.access.active = Some(active);
                tray::status(true, true);
                answer
            }
            _ => bail!("Unknown request"),
        };
        Ok(Reply::json(result))
    }
}
