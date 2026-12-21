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
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const TRAVEL_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

struct Travel {
    lan: Lan,
    until: Instant,
    // Dropping the only sender immediately wakes the one-shot expiry task.
    _cancel: mpsc::Sender<()>,
}

fn travel_network(nets: Vec<Lan>, home: Option<&str>, paired: bool, v: &Value) -> Result<Lan> {
    let home = home.context("Save your home network first")?;
    ensure!(paired, "Pair your browser at home first");
    ensure!(
        v["personal"] == true,
        "Confirm this is your personal hotspot"
    );
    let id = field(v, "id")?;
    let ip: Ipv4Addr = field(v, "ip")?.parse()?;
    ensure!(id != home, "Use your normal connection at home");
    // Never bind an address shared by two profiles or silently follow DHCP.
    let mut choices = nets.into_iter().filter(|l| l.ip == ip);
    let target = choices.next().context("Reconnect your Private hotspot")?;
    ensure!(
        choices.next().is_none() && target.id == id,
        "Select the current hotspot address"
    );
    Ok(target)
}

fn travel_duration(v: &Value, test: bool) -> Duration {
    if test {
        if let Some(seconds @ 1..=10) = v["seconds"].as_u64() {
            return Duration::from_secs(seconds);
        }
    }
    TRAVEL_LIMIT
}

impl Travel {
    fn valid(&self, now: Instant, available: &[Lan]) -> bool {
        let mut entries = available.iter().filter(|l| l.ip == self.lan.ip);
        now < self.until && entries.next() == Some(&self.lan) && entries.next().is_none()
    }
}

struct Hosting {
    lan: Lan,
    _tls: Server,
    _mdns: Option<Advert>,
    _boot: Option<Server>,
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
    travel: Option<Travel>,
    paused: bool,
    access: Access,
    notice: String,
}
impl State {
    fn reap_worker(&mut self) {
        if self.access.active.as_mut().is_some_and(Active::done) {
            self.access.active = None;
            tray::status(self.hosting.is_some(), false);
        }
    }
    fn halt(&mut self) {
        self.access = Access::default();
        self.hosting = None;
        self.travel = None;
        tray::status(false, false);
    }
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
        ("/tab.js", true) => ("text/javascript", include_str!("../web/tab.js")),
        ("/", false) => ("text/html", include_str!("../web/index.html")),
        ("/sync.js", false) => ("text/javascript", include_str!("../web/sync.js")),
        ("/sync-player.js", false) => ("text/javascript", include_str!("../web/sync-player.js")),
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
        Ok(vec![
            Lan {
                id: "lab".into(),
                name: "Loopback test".into(),
                ip: Ipv4Addr::LOCALHOST,
                bits: 8,
            },
            Lan {
                id: "lab-hotspot".into(),
                name: "Personal hotspot test".into(),
                ip: Ipv4Addr::new(127, 0, 0, 2),
                bits: 8,
            },
        ])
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
                travel: None,
                paused: false,
                access: Access::default(),
                notice: String::new(),
            }),
        }))
    }
    pub fn refresh(self: &Arc<Self>) {
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        self.refresh_locked(&mut st);
    }
    fn refresh_locked(self: &Arc<Self>, st: &mut State) {
        if st.paused {
            return;
        }
        let result = (|| -> Result<()> {
            let Some(id) = st.identity.profile.clone() else {
                return Ok(());
            };
            let nets = networks()?;
            if st
                .travel
                .as_ref()
                .is_some_and(|t| !t.valid(Instant::now(), &nets))
            {
                st.halt();
            }
            let net = match &st.travel {
                Some(t) => Some(t.lan.clone()),
                None => nets.into_iter().find(|l| l.id == id),
            };
            if st.hosting.as_ref().map(|h| &h.lan) == net.as_ref() && net.is_some() {
                return Ok(());
            }
            st.access = Access::default();
            st.hosting = None;
            tray::status(false, false);
            let l = net.context("Waiting for the selected Private network")?;
            let tls = http::listen(self.clone(), HTTPS, Some(l.clone()))?;
            let boot = if st.travel.is_none() {
                Some(http::listen(self.clone(), BOOT, Some(l.clone()))?)
            } else {
                None
            };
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
            st.halt();
            st.notice = e.to_string();
        } else {
            st.notice.clear()
        }
    }
    fn end_travel(self: &Arc<Self>, s: &mut State) {
        s.halt();
        self.refresh_locked(s);
    }
    pub fn removed_address(self: &Arc<Self>, ip: Ipv4Addr) {
        if let Ok(mut state) = self.state.lock() {
            if state.travel.as_ref().is_some_and(|t| t.lan.ip == ip) {
                self.end_travel(&mut state);
            }
        }
    }
    fn start_travel(self: &Arc<Self>, s: &mut State, v: &Value) -> Result<()> {
        let lan = travel_network(
            networks()?,
            s.identity.profile.as_deref(),
            s.identity.credential.is_some() && s.identity.binding.is_some(),
            v,
        )?;
        let until = Instant::now() + travel_duration(v, lab());
        let weak = Arc::downgrade(self);
        let (cancel, wake) = mpsc::channel();
        thread::Builder::new()
            .name("travel-expiry".into())
            .spawn(move || {
                if let Err(mpsc::RecvTimeoutError::Timeout) =
                    wake.recv_timeout(until.saturating_duration_since(Instant::now()))
                {
                    if let Some(app) = weak.upgrade() {
                        if let Ok(mut state) = app.state.lock() {
                            if state.travel.as_ref().is_some_and(|t| t.until == until) {
                                app.end_travel(&mut state);
                            }
                        }
                    }
                }
            })?;
        s.halt();
        s.paused = false;
        s.travel = Some(Travel {
            lan,
            until,
            _cancel: cancel,
        });
        self.refresh_locked(s);
        if s.travel.is_none() {
            self.refresh_locked(s);
            bail!("Could not start travel access. Recheck your Private hotspot.");
        }
        Ok(())
    }
    fn stop(self: &Arc<Self>, s: &mut State) {
        if s.travel.is_some() {
            self.end_travel(s);
        } else {
            s.access = Access::default();
            tray::status(s.hosting.is_some(), false);
        }
    }
    pub fn disconnect(self: &Arc<Self>) {
        if let Ok(mut s) = self.state.lock() {
            self.stop(&mut s);
        }
    }
    pub fn check_worker(self: &Arc<Self>) -> bool {
        if let Ok(mut s) = self.state.lock() {
            if s.access.active.is_some() {
                if s.travel.is_some() {
                    self.refresh_locked(&mut s);
                } else if !s.hosting.as_ref().is_some_and(|h| h.lan.current()) {
                    s.halt();
                }
            }
            s.reap_worker();
            return s.access.active.is_some();
        }
        false
    }
    pub fn cert(&self, r: Request, l: &Lan) -> Result<Reply> {
        let s = self.state.lock().unwrap();
        ensure!(
            s.travel.is_none()
                && !r.post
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
        if s.travel.is_some() {
            ensure!(
                matches!(
                    r.path.as_str(),
                    "/status" | "/end-travel" | "/stop" | "/disable"
                ),
                "End travel access before changing hosting or pairing"
            );
        }
        let mut response = json!({"ok":true});
        match r.path.as_str() {
            "/status" => {
                s.reap_worker();
                let selected = s.identity.profile.clone();
                if s.travel.is_some() {
                    self.refresh_locked(&mut s);
                } else if s.hosting.as_ref().is_some_and(|h| !h.lan.current()) {
                    s.halt();
                    s.notice = "Home network unavailable. Reconnect to your saved network.".into();
                }
                let address = s.hosting.as_ref().map(|h| h.lan.ip);
                let nets: Vec<_> = networks()?
                    .into_iter()
                    .map(|l| json!({"id":l.id,"name":l.name,"ip":l.ip}))
                    .collect();
                response = json!({"networks":nets,"profile":selected,"address":address,"notice":s.notice,
 "remote":format!("https://{}:{HTTPS}/",self.host),"fingerprint":fingerprint(&s.identity.ca),"expires":s.identity.expires,
 "paired":s.identity.credential.is_some(),"peer":s.access.active.as_ref().map(|a|a.peer),
 "ffmpeg":ffmpeg().is_ok(),"lab":lab(),"paused":s.paused});
                if let Some(active) = &s.access.active {
                    response["tab"] = active.tab();
                }
                if let Some(t) = &s.travel {
                    response["travel"] = json!({"id":t.lan.id,"name":t.lan.name,"ip":t.lan.ip,
                        "seconds":t.until.saturating_duration_since(Instant::now()).as_secs()});
                }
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
                s.paused = false;
                drop(s);
                self.refresh();
                return Ok(Reply::json(response));
            }
            "/travel" => self.start_travel(&mut s, &r.json)?,
            "/end-travel" => {
                ensure!(s.travel.is_some(), "Travel access already ended");
                self.end_travel(&mut s);
            }
            "/stop" => self.stop(&mut s),
            "/disable" => {
                let travel = s.travel.is_some();
                s.halt();
                if travel {
                    s.paused = true;
                    s.notice =
                        "Hosting paused until restart. Your home network is still saved.".into();
                } else {
                    s.identity.profile = None;
                    s.identity.save(&self.dir)?;
                    s.paused = false;
                    s.notice.clear();
                }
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
    pub fn remote(self: &Arc<Self>, r: Request, peer: Ipv4Addr, l: &Lan) -> Result<Reply> {
        let mut s = self.state.lock().unwrap();
        if s.travel.is_some() {
            self.refresh_locked(&mut s);
        }
        ensure!(
            s.hosting.as_ref().is_some_and(|h| &h.lan == l),
            "Listener off"
        );
        if !r.post {
            return asset(&r.path, false);
        }
        // Travel already revalidated the exact profile and address above.
        ensure!(
            l.allows(peer) && (s.travel.is_some() || l.current()),
            "Recheck your Private network"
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
                    s.travel.is_none()
                        && s.identity.credential.is_none()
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
                            s.travel.is_none()
                                && s.identity.credential.is_none()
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
                let offer = field(v, "sdp")?;
                let encoder = ffmpeg()?;
                if s.access.active.is_some() {
                    // A suspended tab may never deliver its final WebRTC message.
                    // Only a fresh, verified offer can replace it. Drop the worker
                    // under the session lock to release input, audio and UDP first.
                    crate::stream::validate_replacement(offer)?;
                    s.access.active = None;
                    tray::status(true, false);
                }
                let (active, answer) = Active::launch(&encoder, l.ip, peer, offer)?;
                if s.travel
                    .as_ref()
                    .is_some_and(|t| Instant::now() >= t.until || !t.lan.current())
                {
                    drop(active);
                    self.end_travel(&mut s);
                    bail!("Travel access ended");
                }
                s.access.active = Some(active);
                tray::status(true, true);
                answer
            }
            _ => bail!("Unknown request"),
        };
        Ok(Reply::json(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn personal() -> Lan {
        Lan {
            id: "hotspot".into(),
            name: "Personal hotspot".into(),
            ip: Ipv4Addr::new(192, 168, 42, 2),
            bits: 24,
        }
    }

    #[test]
    fn travel_needs_pairing_consent_and_one_exact_network() {
        let selected = json!({"id":"hotspot","ip":"192.168.42.2","personal":true});
        let start =
            |home, paired, body: &Value| travel_network(vec![personal()], home, paired, body);
        let home = Some("home");
        assert_eq!(start(home, true, &selected).unwrap(), personal());
        assert!(start(home, false, &selected).is_err());
        assert!(start(None, true, &selected).is_err());
        assert!(start(Some("hotspot"), true, &selected).is_err());
        for (name, value) in [
            ("ip", json!("192.168.42.9")),
            ("id", json!("campus")),
            ("personal", json!(false)),
        ] {
            let mut invalid = selected.clone();
            invalid[name] = value;
            assert!(start(home, true, &invalid).is_err());
        }
        assert!(travel_network(vec![personal(), personal()], home, true, &selected).is_err());
    }

    #[test]
    fn no_roaming_or_renewal_and_lab_timeout_only() {
        let now = Instant::now();
        let (cancel, _watch) = mpsc::channel();
        let t = Travel {
            lan: personal(),
            until: now + TRAVEL_LIMIT,
            _cancel: cancel,
        };
        assert!(t.valid(now, &[personal()]));
        assert!(!t.valid(now, &[]));
        assert!(!t.valid(now, &[personal(), personal()]));
        assert!(!t.valid(
            now,
            &[Lan {
                id: "other".into(),
                ..personal()
            }]
        ));
        assert!(!t.valid(
            now,
            &[Lan {
                ip: Ipv4Addr::new(192, 168, 42, 3),
                ..personal()
            }]
        ));
        assert!(!t.valid(now + Duration::from_secs(7200), &[personal()]));
        assert_eq!(
            travel_duration(&json!({"seconds":3}), true),
            Duration::from_secs(3)
        );
        assert_eq!(travel_duration(&json!({"seconds":3}), false), TRAVEL_LIMIT);
        assert_eq!(
            travel_duration(&json!({"seconds":7201}), true),
            TRAVEL_LIMIT
        );
    }
}
