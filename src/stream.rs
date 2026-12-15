//! One authenticated desktop session per worker. The browser initiates ICE and
//! DTLS. No candidates supplied by it cause DNS lookups or outbound probes.
use std::{
    io::{self, ErrorKind, Write},
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use crate::{controls::Controls, sound::Audio, video::Video};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use str0m::{
    change::SdpOffer,
    channel::{ChannelId, Reliability},
    format::Codec,
    media::{MediaKind, MediaTime, Mid, Pt},
    net::{Protocol, Receive},
    Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig,
};

// Preserve the panel's 16:10 aspect ratio, including at the mobile fallback
// sizes. 60 fps ceilings reflect H.264 macroblocks/s and HEVC luma samples/s.
const SIZES: [(u32, u32); 6] = [
    (832, 520),
    (1152, 720),
    (1728, 1080),
    (1920, 1200),
    (2560, 1600),
    (2880, 1800),
];
const AVC_LEVELS: [u8; 6] = [31, 32, 42, 50, 51, 52];
const HEVC_LEVELS: [u8; 6] = [93, 120, 123, 150, 150, 153];
const TARGETS: [u32; 6] = [5, 8, 18, 25, 32, 40];
const MINIMUMS: [u32; 6] = [3, 4, 6, 8, 12, 15];
const SECOND: Duration = Duration::from_secs(1);
const CHUNK: usize = 16 * 1024 - 5;

#[derive(Default)]
struct Offer {
    avc: Option<u32>,
    hevc: Option<u8>,
    audio: bool,
}

impl Offer {
    // The answerer must honor the receiver's level even when level asymmetry
    // is allowed. Only accept an offer for our specific receive-only client.
    fn parse(sdp: &str) -> Result<Self> {
        ensure!(sdp.len() <= 128 * 1024, "Offer too large");
        let mut offer = Self::default();
        let mut video = false;
        let mut data = false;
        for m in sdp.split("\nm=").skip(1) {
            let mut lines = m.lines();
            let head = lines.next().unwrap_or("");
            let mut words = head.split_ascii_whitespace();
            let kind = words.next().context("Missing media type")?;
            ensure!(words.next() != Some("0"), "Inactive media line");
            match kind {
                "application" if !data => {
                    data = true;
                    continue;
                }
                "video" if !video => video = true,
                "audio" if !offer.audio => offer.audio = true,
                _ => bail!("Unexpected media line"),
            }
            ensure!(
                lines.clone().any(|l| l == "a=recvonly"),
                "Only receiving tracks are allowed"
            );
            if kind != "video" {
                continue;
            }
            for line in lines.clone().filter_map(|l| l.strip_prefix("a=rtpmap:")) {
                let Some((pt, codec)) = line.split_once(' ') else {
                    continue;
                };
                let prefix = format!("a=fmtp:{pt} ");
                let fmt = lines
                    .clone()
                    .find_map(|l| l.strip_prefix(&prefix))
                    .unwrap_or("");
                let param = |key: &str| {
                    fmt.split(';').find_map(|pair| {
                        let (k, v) = pair.trim().split_once('=')?;
                        k.eq_ignore_ascii_case(key).then_some(v.trim())
                    })
                };
                if codec.eq_ignore_ascii_case("H264/90000")
                    && param("packetization-mode") == Some("1")
                {
                    let Ok(id) =
                        u32::from_str_radix(param("profile-level-id").unwrap_or("42e01f"), 16)
                    else {
                        continue;
                    };
                    // Constrained baseline equivalents per RFC 6184 table 5.
                    let flags = (id >> 8) as u8;
                    let baseline = match id >> 16 {
                        0x42 => flags & 0x4f == 0x40,
                        0x4d => flags & 0x8f == 0x80,
                        0x58 => flags & 0xcf == 0xc0,
                        _ => false,
                    };
                    if baseline && (id as u8) > offer.avc.unwrap_or(0) as u8 {
                        offer.avc = Some(id);
                    }
                } else if codec.eq_ignore_ascii_case("H265/90000")
                    && param("profile-id").unwrap_or("1") == "1"
                    && param("tier-flag").unwrap_or("0") == "0"
                {
                    let level = param("level-id").and_then(|s| s.parse().ok()).unwrap_or(93);
                    offer.hevc = Some(offer.hevc.unwrap_or(0).max(level));
                }
            }
        }
        ensure!(video && data, "The browser must request video and controls");
        ensure!(
            offer.avc.is_some() || offer.hevc.is_some(),
            "No common H.264 or HEVC profile"
        );
        Ok(offer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pathway {
    Avc,
    Hevc,
    Frames,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Setting {
    size: usize,
    mbps: u32,
    path: Pathway,
}
impl Setting {
    fn codec(self) -> &'static str {
        if self.path == Pathway::Hevc {
            "hevc"
        } else {
            "h264"
        }
    }
    fn transport(self) -> &'static str {
        if self.path == Pathway::Frames {
            "frames"
        } else {
            "rtp"
        }
    }
}

#[derive(Default)]
struct Tracks {
    video: Option<Mid>,
    avc: Option<Pt>,
    hevc: Option<Pt>,
    audio: Option<(Mid, Pt)>,
    control: Option<ChannelId>,
    frames: Option<ChannelId>,
}

struct Quality {
    mode: &'static str,
    preference: Option<Pathway>,
    webcodecs: bool,
    cap: u32,
    size: usize,
    rate: u32,
    good: u32,
    bad: u32,
    changed: Instant,
}

impl Quality {
    fn new(now: Instant) -> Self {
        Self {
            mode: "auto",
            preference: None,
            webcodecs: false,
            cap: 40,
            size: 3,
            rate: TARGETS[3],
            good: 0,
            bad: 0,
            changed: now,
        }
    }
    fn ceiling(&self) -> usize {
        match self.mode {
            "1080p" => 2,
            "1200p" => 3,
            "1600p" => 4,
            _ => 5,
        }
    }
    fn set(&mut self, msg: &Value) -> Result<()> {
        let mode = match msg["mode"].as_str().unwrap_or(self.mode) {
            "auto" => "auto",
            "native" => "native",
            "1080p" => "1080p",
            "1200p" => "1200p",
            "1600p" => "1600p",
            _ => bail!("Unknown quality mode"),
        };
        let prefer = match msg["codec"].as_str() {
            Some("hevc") => Some(Pathway::Hevc),
            Some("h264") => Some(Pathway::Avc),
            Some("auto") => None,
            None => self.preference,
            _ => bail!("Unknown codec"),
        };
        let wc = msg["webcodecs"].as_bool().unwrap_or(self.webcodecs);
        let cap = msg["mbps"].as_u64().unwrap_or(40).clamp(8, 40) as u32;
        if (self.mode, self.preference, self.webcodecs, self.cap) != (mode, prefer, wc, cap) {
            self.mode = mode;
            self.preference = prefer;
            self.webcodecs = wc;
            self.cap = cap;
            self.size = if mode == "auto" { 3 } else { self.ceiling() };
            self.rate = if msg["mbps"].is_number() {
                cap
            } else {
                TARGETS[self.size]
            };
            self.reset();
        }
        Ok(())
    }
    fn choose(&self, offer: &Offer, tracks: &Tracks) -> Option<Setting> {
        let avc = offer.avc.filter(|_| tracks.avc.is_some()).unwrap_or(0) as u8;
        let hevc = offer.hevc.filter(|_| tracks.hevc.is_some()).unwrap_or(0);
        for size in (0..=self.size).rev() {
            let h265 = hevc >= HEVC_LEVELS[size];
            let path = if self.preference == Some(Pathway::Hevc) && h265 {
                Pathway::Hevc
            } else if avc >= AVC_LEVELS[size] {
                Pathway::Avc
            } else if h265 && self.preference != Some(Pathway::Avc) {
                Pathway::Hevc
            } else if self.webcodecs && tracks.frames.is_some() {
                Pathway::Frames
            } else {
                continue;
            };
            let limit = if path == Pathway::Hevc {
                [10, 12, 20, 25, 25, 40]
            } else {
                [14, 20, 40, 40, 40, 40]
            };
            let rate = if size < self.size {
                self.rate.min(TARGETS[size])
            } else {
                self.rate
            };
            return Some(Setting {
                size,
                mbps: rate.min(self.cap).min(limit[size]),
                path,
            });
        }
        None
    }
    fn reset(&mut self) {
        self.good = 0;
        self.bad = 0;
        self.changed = Instant::now();
    }
    // Encoder restarts cost a keyframe. Avoid changing on isolated loss or
    // during warmup. Step bitrate down before sacrificing desktop resolution.
    fn adapt(&mut self, current: Setting, congested: bool, healthy: bool) {
        if self.changed.elapsed() < SECOND * 5 {
            return;
        }
        self.bad = if congested { self.bad + 1 } else { 0 };
        self.good = if healthy && !congested {
            self.good + 1
        } else {
            0
        };
        if self.bad >= 3 {
            self.size = current.size;
            let floor = MINIMUMS[self.size].min(self.cap);
            if current.mbps > floor {
                self.rate = (current.mbps * 2 / 3).max(floor);
            } else if self.size > 0 {
                self.size -= 1;
                self.rate = current.mbps.min(TARGETS[self.size]);
            }
            self.reset();
        } else if self.good >= 12 {
            let target = if current.path == Pathway::Hevc && current.size == 4 {
                25
            } else {
                TARGETS[current.size]
            }
            .min(self.cap);
            if current.mbps < target {
                self.rate = (current.mbps + 4).min(target);
            } else if current.size < self.ceiling() && self.cap >= MINIMUMS[current.size + 1] {
                self.size = current.size + 1;
                self.rate = TARGETS[self.size].min(self.cap);
            }
            self.reset();
        }
    }
}

// Capture validation and teardown can both take several seconds. A single
// outstanding replacement keeps the old stream live while probing the new one.
struct Capture {
    active: Option<(Setting, Video)>,
    pending: Option<(Setting, Receiver<Result<Video>>)>,
    changed: Instant,
    last_frame: Instant,
    retry: u8,
}
impl Capture {
    fn new(now: Instant) -> Self {
        Self {
            active: None,
            pending: None,
            changed: now,
            last_frame: now,
            retry: 0,
        }
    }
    fn request(&mut self, ffmpeg: &Path, setting: Setting, test: bool) {
        if self.pending.is_some() || self.active.as_ref().is_some_and(|(s, _)| s == &setting) {
            return;
        }
        if self.active.is_some() && self.changed.elapsed() < SECOND * 2 {
            return;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let path = ffmpeg.to_owned();
        let (w, h) = SIZES[setting.size];
        thread::spawn(move || {
            let start = if test { Video::synthetic } else { Video::start };
            let _ = tx.send(start(&path, w, h, setting.mbps, setting.codec()));
        });
        self.pending = Some((setting, rx));
        self.changed = Instant::now();
    }
    fn poll(&mut self) -> Result<bool> {
        let Some((setting, rx)) = self.pending.as_ref() else {
            return Ok(false);
        };
        let setting = *setting;
        let result = match rx.try_recv() {
            Ok(v) => v,
            Err(TryRecvError::Empty) => return Ok(false),
            Err(TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Encoder stopped during startup"))
            }
        };
        self.pending = None;
        let video = result?;
        if let Some(old) = self.active.replace((setting, video)) {
            thread::spawn(move || drop(old));
        }
        self.last_frame = Instant::now();
        Ok(true)
    }
}

// A fallback for browsers whose WebRTC decoder advertises a low H.264
// profile level while their WebCodecs decoder supports a larger picture.
// Keep control data independent of frame assembly. Never drop an isolated
// delta frame then forward predictions that depend on the lost reference.
struct Packet {
    ms: u32,
    key: bool,
    offset: usize,
    data: Vec<u8>,
}
#[derive(Default)]
struct Framer {
    waiting_for_idr: bool,
    pressure: bool,
    packet: Option<Packet>,
}
impl Framer {
    fn begin(&mut self, rtc: &mut Rtc, id: ChannelId, ms: u32, data: Vec<u8>) -> Result<bool> {
        let key = data
            .windows(4)
            .any(|s| s[..3] == [0, 0, 1] && s[3] & 31 == 5);
        if self.waiting_for_idr && !key {
            return Ok(false);
        }
        let mut channel = rtc.channel(id).context("Frame channel closed")?;
        let queued = channel.buffered_amount();
        if queued > 256 * 1024
            || queued + data.len() + data.len() / CHUNK * 5 + 5 > 2 * 1024 * 1024 - 65536
        {
            self.pressure = true;
            self.waiting_for_idr = true;
            return Ok(false);
        }
        self.packet = Some(Packet {
            ms,
            key,
            offset: 0,
            data,
        });
        self.waiting_for_idr = false;
        Ok(true)
    }
    // One mutation per str0m poll cycle, even on a large IDR.
    fn advance(&mut self, rtc: &mut Rtc, id: ChannelId) -> Result<Option<usize>> {
        let Some(p) = self.packet.as_mut() else {
            return Ok(None);
        };
        let end = (p.offset + CHUNK).min(p.data.len());
        let last = end == p.data.len();
        let mut chunk = Vec::with_capacity(end - p.offset + 5);
        chunk.push(((p.offset == 0) as u8) | ((last as u8) << 1) | ((p.key as u8) << 2));
        chunk.extend_from_slice(&p.ms.to_be_bytes());
        chunk.extend_from_slice(&p.data[p.offset..end]);
        if !rtc
            .channel(id)
            .context("Frame channel closed")?
            .write(true, &chunk)?
        {
            self.waiting_for_idr = true;
            self.pressure = true;
            self.packet = None;
            return Ok(None);
        }
        p.offset = end;
        if last {
            self.packet = None;
            return Ok(Some(end));
        }
        Ok(None)
    }
}

#[derive(Default)]
struct Metrics {
    bytes: u64,
    frames: u32,
    loss: Option<f64>,
    rtt: Option<f64>,
    feedback: Option<Value>,
}
struct Session<'a> {
    ffmpeg: &'a Path,
    offer: Offer,
    tracks: Tracks,
    controls: Option<Controls>,
    quality: Quality,
    capture: Capture,
    metrics: Metrics,
    framer: Framer,
    audio: Option<Audio>,
    audio_ms: Option<u64>,
    origin: Instant,
    last_msg: Instant,
    check_lock: Instant,
    last_report: Instant,
    ready: Option<Instant>,
}

fn send(rtc: &mut Rtc, id: ChannelId, value: Value) -> Result<()> {
    let mut channel = rtc.channel(id).context("Control channel closed")?;
    let data = serde_json::to_vec(&value)?;
    ensure!(channel.write(false, &data)?, "Control channel stalled");
    Ok(())
}

impl Session<'_> {
    fn message(&mut self, msg: &Value) -> Result<Option<Value>> {
        match msg["t"].as_str() {
            Some("ping") => return Ok(Some(json!({"t":"pong","id":msg["id"]}))),
            Some("feedback") => self.metrics.feedback = Some(msg.clone()),
            Some("quality") => {
                self.quality.set(msg)?;
                self.ready = Some(Instant::now());
            }
            Some("audio") if self.controls.is_some() => {
                if msg["enabled"].as_bool().context("Invalid audio toggle")? {
                    ensure!(
                        self.tracks.audio.is_some(),
                        "Reopen with an Opus audio track"
                    );
                    if self.audio.is_none() {
                        self.audio = Some(Audio::start(self.ffmpeg)?);
                    }
                } else {
                    self.audio = None;
                }
                return Ok(Some(json!({"t":"audio","enabled":self.audio.is_some()})));
            }
            _ => {
                return self
                    .controls
                    .as_mut()
                    .context("Input and sound disabled during local test")?
                    .handle(msg)
            }
        }
        Ok(None)
    }
    fn event(&mut self, rtc: &mut Rtc, event: Event) -> Result<bool> {
        match event {
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => return Ok(false),
            Event::MediaAdded(m) => {
                ensure!(
                    m.direction.is_sending() && !m.direction.is_receiving(),
                    "Media direction mismatch"
                );
                let writer = rtc.writer(m.mid).context("Missing sender")?;
                if m.kind == MediaKind::Video {
                    self.tracks.video = Some(m.mid);
                }
                for param in writer.payload_params() {
                    match param.spec().codec {
                        Codec::H264 => self.tracks.avc = Some(param.pt()),
                        Codec::H265 => self.tracks.hevc = Some(param.pt()),
                        Codec::Opus => self.tracks.audio = Some((m.mid, param.pt())),
                        _ => {}
                    }
                }
            }
            Event::ChannelOpen(id, name) => {
                let channel = rtc.channel(id).context("Data channel unavailable")?;
                let config = channel.config().context("Missing DCEP configuration")?;
                ensure!(
                    config.ordered && config.reliability == Reliability::Reliable,
                    "Reliable ordered data channels required"
                );
                match name.as_str() {
                    "control" if self.tracks.control.is_none() => {
                        self.tracks.control = Some(id);
                        self.ready = Some(Instant::now() + Duration::from_millis(500));
                        self.last_msg = Instant::now();
                    }
                    "frames" if self.tracks.frames.is_none() => self.tracks.frames = Some(id),
                    _ => bail!("Unexpected data channel"),
                }
            }
            Event::ChannelClose(id) if self.tracks.control == Some(id) => return Ok(false),
            Event::ChannelClose(id) if self.tracks.frames == Some(id) => {
                self.tracks.frames = None;
                self.framer.packet = None;
            }
            Event::ChannelData(msg) => {
                ensure!(
                    self.tracks.control == Some(msg.id) && !msg.binary && msg.data.len() <= 65536,
                    "Invalid control message"
                );
                let value: Value = serde_json::from_slice(&msg.data)?;
                ensure!(value.is_object(), "Invalid control payload");
                self.last_msg = Instant::now();
                if value["t"] == "bye" {
                    return Ok(false);
                }
                match self.message(&value) {
                    Ok(Some(reply)) => send(rtc, msg.id, reply)?,
                    Ok(None) => {}
                    Err(e) => send(rtc, msg.id, json!({"t":"error","message":e.to_string()}))?,
                }
            }
            Event::MediaEgressStats(s) if Some(s.mid) == self.tracks.video => {
                self.metrics.rtt = s.rtt.map(|d| d.as_secs_f64() * 1000.0);
                self.metrics.loss = s.loss.map(f64::from);
            }
            _ => {}
        }
        Ok(true)
    }

    fn report(&mut self, rtc: &mut Rtc, id: ChannelId, now: Instant) -> Result<()> {
        let seconds = (now - self.last_report).as_secs_f64();
        self.last_report = now;
        let m = std::mem::take(&mut self.metrics);
        let Some((s, encoder)) = &self.capture.active else {
            return Ok(());
        };
        let fb = m.feedback.unwrap_or(Value::Null);
        let rtt = fb["rtt"].as_f64().or(m.rtt);
        let loss = fb["loss"].as_f64().or(m.loss);
        let fps = m.frames as f64 / seconds;
        let client = fb["fps"].as_f64();
        let pressure = std::mem::take(&mut self.framer.pressure);
        let actual = m.bytes as f64 * 8.0 / seconds / 1e6;
        let delivery_problem = actual > 6.
            && fb["actualMbps"]
                .as_f64()
                .is_some_and(|v| v > 0. && v < actual * 0.65);
        let congested = pressure
            || delivery_problem
            || loss.is_some_and(|v| v > 0.015)
            || rtt.is_some_and(|v| v > 55.)
            || fb["dropped"].as_f64().is_some_and(|v| v > 0.06)
            || fps < 42.
            || (fps > 50. && client.is_some_and(|v| v < 42.));
        let healthy = client.is_some_and(|v| v >= 55.)
            && fps >= 55.
            && rtt.unwrap_or(0.) < 24.
            && loss.unwrap_or(0.) <= 0.003;
        if self.capture.pending.is_none() {
            self.quality.adapt(*s, congested, healthy);
        }
        let (width, height) = SIZES[s.size];
        send(
            rtc,
            id,
            json!({"t":"stats","width":width,"height":height,"mode":self.quality.mode,
            "transport":s.transport(),"codec":s.codec(),"mbps":s.mbps,"encoder":encoder.encoder(),
            "actualMbps":(actual*10.0).round()/10.0,"fps":fps.round(),
            "limited":s.size<self.quality.size,"audio":self.audio.is_some(),"rtt":rtt,"loss":loss}),
        )
    }
    fn tick(&mut self, rtc: &mut Rtc, now: Instant) -> Result<bool> {
        ensure!(
            now - self.last_msg < SECOND * 15,
            "Phone stopped responding"
        );
        if now >= self.check_lock {
            if let Some(ctrl) = &self.controls {
                ensure!(ctrl.is_unlocked(), "Desktop is locked");
            }
            self.check_lock = now + Duration::from_millis(200);
        }
        let Some(id) = self.tracks.control else {
            return Ok(false);
        };
        if !self.ready.is_some_and(|start| now >= start) {
            return Ok(false);
        }
        if let Some(ch) = self.tracks.frames.filter(|_| self.framer.packet.is_some()) {
            if let Some(bytes) = self.framer.advance(rtc, ch)? {
                self.metrics.bytes += bytes as u64;
                self.metrics.frames += 1;
            }
            return Ok(true);
        }
        if self.quality.webcodecs && self.tracks.frames.is_none() && now - self.origin < SECOND {
            return Ok(false);
        }
        let setting = self
            .quality
            .choose(&self.offer, &self.tracks)
            .context("Unsupported receive profile")?;
        self.capture
            .request(self.ffmpeg, setting, self.controls.is_none());
        match self.capture.poll() {
            Ok(true) => {
                self.quality.reset();
                self.framer.waiting_for_idr = true;
                self.last_report = now;
                self.metrics = Metrics::default();
                let (s, video) = self.capture.active.as_ref().unwrap();
                let (w, h) = SIZES[s.size];
                send(
                    rtc,
                    id,
                    json!({"t":"stream","width":w,"height":h,"transport":s.transport(),"codec":s.codec(),
                    "mbps":s.mbps,"encoder":video.encoder()}),
                )?;
                return Ok(true);
            }
            Ok(false) => {}
            Err(e) => {
                if setting.path == Pathway::Hevc {
                    self.tracks.hevc = None;
                } else if setting.size > 0 {
                    self.quality.size = setting.size - 1;
                    self.quality.rate = TARGETS[setting.size - 1];
                } else {
                    return Err(e);
                }
                self.quality.reset();
                send(
                    rtc,
                    id,
                    json!({"t":"error","message":format!("Encoder unavailable, trying a fallback. {e}")}),
                )?;
                return Ok(true);
            }
        }
        if now - self.last_report >= SECOND {
            self.report(rtc, id, now)?;
            return Ok(true);
        }
        let ms = (now - self.origin).as_millis() as u64;
        if let (Some((mid, pt)), Some(audio)) = (self.tracks.audio, &mut self.audio) {
            match audio.try_frame() {
                Ok(Some(packet)) => {
                    let next =
                        self.audio_ms
                            .map_or(ms, |last| if ms > last + 100 { ms } else { last + 20 });
                    self.audio_ms = Some(next);
                    rtc.writer(mid).context("Audio sender unavailable")?.write(
                        pt,
                        now,
                        MediaTime::from_millis(next),
                        packet,
                    )?;
                    return Ok(true);
                }
                Ok(None) => {}
                Err(e) => {
                    self.audio = None;
                    send(rtc, id, json!({"t":"error","message":e.to_string()}))?;
                    return Ok(true);
                }
            }
        }
        let Some((s, video)) = self.capture.active.as_mut() else {
            return Ok(false);
        };
        let data = match video.try_frame() {
            Ok(Some(frame)) => frame,
            Ok(None) if now - self.capture.last_frame < SECOND * 6 => return Ok(false),
            _ => {
                ensure!(self.capture.retry < 2, "Display capture stopped");
                self.capture.retry += 1;
                let old = self.capture.active.take();
                thread::spawn(move || drop(old));
                return Ok(false);
            }
        };
        self.capture.last_frame = now;
        let bytes = data.len();
        if s.path == Pathway::Frames {
            let Some(ch) = self.tracks.frames else {
                return Ok(false);
            };
            return self.framer.begin(rtc, ch, ms as u32, data);
        } else {
            let mid = self.tracks.video.context("Video track unavailable")?;
            let pt = if s.path == Pathway::Hevc {
                self.tracks.hevc
            } else {
                self.tracks.avc
            }
            .context("Codec unavailable")?;
            let stamp = MediaTime::from_micros((now - self.origin).as_micros() as u64);
            rtc.writer(mid)
                .context("Video sender unavailable")?
                .playout_delay(MediaTime::from_millis(0), MediaTime::from_millis(0))
                .write(pt, now, stamp, data)?;
        }
        self.metrics.bytes += bytes as u64;
        self.metrics.frames += 1;
        Ok(true)
    }
}

pub fn run(
    ffmpeg: &Path,
    local: Ipv4Addr,
    peer: Ipv4Addr,
    offer: &str,
    port: u16,
    test: bool,
) -> Result<()> {
    if test {
        ensure!(
            local.is_loopback() && peer.is_loopback(),
            "Local test requires loopback"
        );
    } else {
        ensure!(
            local.is_private() && peer.is_private() && local != peer,
            "Private LAN addresses required"
        );
    }
    let caps = Offer::parse(offer)?;
    // ICE-lite responds to the first authenticated connectivity check. The
    // browser's private addresses, including .local candidates, are unnecessary.
    let mut sdp = String::with_capacity(offer.len());
    for line in offer.lines() {
        if !line.starts_with("a=candidate:") && !line.starts_with("a=end-of-candidates") {
            sdp.push_str(line);
            sdp.push_str("\r\n");
        }
    }
    let incoming = SdpOffer::from_sdp_string(&sdp)?;
    let socket =
        UdpSocket::bind((local, port)).context("Cannot bind the private WebRTC UDP socket")?;
    let addr = socket.local_addr()?;
    socket.set_nonblocking(true)?;
    let mut config = RtcConfig::new()
        .set_ice_lite(true)
        .clear_codecs()
        .enable_opus(caps.audio, false)
        .enable_h265(caps.hevc.is_some())
        .set_sctp_max_buffered_amount(2 * 1024 * 1024)
        .set_sctp_max_message_size(65536)
        .set_stats_interval(Some(SECOND));
    if let Some(profile) = caps.avc {
        config
            .codec_config()
            .add_h264(96.into(), Some(97.into()), true, profile);
    }
    let ctrl = if test { None } else { Some(Controls::new()?) };
    let now = Instant::now();
    let mut rtc = config.build(now);
    rtc.add_local_candidate(Candidate::host(addr, "udp")?)
        .context("Rejected host ICE candidate")?;
    let answer = rtc.sdp_api().accept_offer(incoming)?;
    println!("{}", serde_json::to_string(&answer)?);
    io::stdout().flush()?;
    let mut session = Session {
        ffmpeg,
        offer: caps,
        tracks: Tracks::default(),
        controls: ctrl,
        quality: Quality::new(now),
        capture: Capture::new(now),
        metrics: Metrics::default(),
        framer: Framer::default(),
        audio: None,
        audio_ms: None,
        origin: now,
        last_msg: now,
        check_lock: now,
        last_report: now,
        ready: None,
    };
    let result = drive(&mut rtc, &mut session, &socket, peer);
    // No more desktop events after a local stop. Send the shutdown records
    // without waiting for a possibly offline phone or delaying key release.
    drop(session.controls.take());
    if rtc.close().is_ok() {
        while rtc.is_alive() {
            match rtc.poll_output() {
                Ok(Output::Transmit(tx)) => {
                    if tx.destination.ip() == IpAddr::V4(peer) && tx.proto == Protocol::Udp {
                        let _ = socket.send_to(&tx.contents, tx.destination);
                    }
                }
                Ok(Output::Event(_)) => continue,
                _ => break,
            }
        }
    }
    result
}

fn drive(
    rtc: &mut Rtc,
    session: &mut Session<'_>,
    socket: &UdpSocket,
    peer: Ipv4Addr,
) -> Result<()> {
    let addr = socket.local_addr()?;
    let mut buf = [0; 4096];
    while rtc.is_alive() && !crate::STOP.load(std::sync::atomic::Ordering::Relaxed) {
        let due = match rtc.poll_output()? {
            Output::Transmit(tx) => {
                if tx.destination.ip() == IpAddr::V4(peer) && tx.proto == Protocol::Udp {
                    match socket.send_to(&tx.contents, tx.destination) {
                        Ok(_) => {}
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            session.framer.pressure = true
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                continue;
            }
            Output::Event(event) => {
                if !session.event(rtc, event)? {
                    break;
                }
                continue;
            }
            Output::Timeout(deadline) => deadline,
        };
        let now = Instant::now();
        if now >= due {
            rtc.handle_input(Input::Timeout(now))?;
            continue;
        }
        if session.tick(rtc, now)? {
            continue;
        }
        match socket.recv_from(&mut buf) {
            Ok((n, source)) if source.ip() == IpAddr::V4(peer) => {
                if let Ok(contents) = (&buf[..n]).try_into() {
                    let packet = Receive {
                        proto: Protocol::Udp,
                        source,
                        destination: addr,
                        contents,
                    };
                    let input = Input::Receive(now, packet);
                    if rtc.accepts(&input) {
                        rtc.handle_input(input)?;
                    }
                }
            }
            Ok(_) => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep((due - now).min(Duration::from_millis(1)));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFER:&str="v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 108 49\r\na=recvonly\r\na=rtpmap:108 H264/90000\r\na=fmtp:108 packetization-mode=1;profile-level-id=42e01f\r\na=rtpmap:49 H265/90000\r\na=fmtp:49 profile-id=1;tier-flag=0;level-id=153\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";

    #[test]
    fn require_receive_only_browser() {
        assert!(Offer::parse(OFFER).is_ok());
        assert!(Offer::parse(&OFFER.replace("recvonly", "sendrecv")).is_err());
        assert!(Offer::parse(&OFFER.replace("m=application", "m=video")).is_err());
        assert!(Offer::parse("v=0\r\n").is_err());
    }

    #[test]
    fn honor_remote_video_levels() {
        let caps = Offer::parse(OFFER).unwrap();
        let tracks = Tracks {
            avc: Some(108.into()),
            hevc: Some(49.into()),
            ..Default::default()
        };
        let mut q = Quality::new(Instant::now());
        let s = q.choose(&caps, &tracks).unwrap();
        assert_eq!(
            s,
            Setting {
                size: 3,
                mbps: 25,
                path: Pathway::Hevc
            }
        );
        q.set(&json!({"mode":"native","codec":"h264"})).unwrap();
        assert_eq!(q.choose(&caps, &tracks).unwrap().size, 0);
        let richer = Offer::parse(&OFFER.replace("42e01f", "42e033")).unwrap();
        assert_eq!(q.choose(&richer, &tracks).unwrap().size, 4);
        q.set(&json!({"mode":"1080p","codec":"auto"})).unwrap();
        assert_eq!(q.choose(&richer, &tracks).unwrap().path, Pathway::Avc);
    }

    #[test]
    fn reduce_rate_before_pixels_and_probe_after_recovery() {
        let mut q = Quality::new(Instant::now());
        let current = Setting {
            size: 3,
            mbps: 25,
            path: Pathway::Avc,
        };
        q.changed -= SECOND * 6;
        for _ in 0..2 {
            q.adapt(current, true, false)
        }
        assert_eq!(q.rate, 25);
        q.adapt(current, true, false);
        assert!(q.rate < 25 && q.size == 3);
        q.changed -= SECOND * 6;
        for _ in 0..3 {
            q.adapt(Setting { mbps: 8, ..current }, true, false)
        }
        assert_eq!(q.size, 2);
        q.changed -= SECOND * 6;
        for _ in 0..12 {
            q.adapt(
                Setting {
                    size: 2,
                    mbps: 18,
                    ..current
                },
                false,
                true,
            )
        }
        assert_eq!((q.size, q.rate), (3, 25));
    }

    #[test]
    fn lab_rejects_non_loopback_before_negotiation() {
        let local = Ipv4Addr::LOCALHOST;
        let peer = Ipv4Addr::new(192, 168, 1, 22);
        let e = run(Path::new("unused"), local, peer, OFFER, 0, true).unwrap_err();
        assert!(e.to_string().contains("loopback"));
        let e = run(Path::new("unused"), local, peer, OFFER, 0, false).unwrap_err();
        assert!(e.to_string().contains("Private LAN"));
    }
}
