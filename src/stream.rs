//! One authenticated desktop session per worker. The browser initiates ICE and
//! DTLS. No candidates supplied by it cause DNS lookups or outbound probes.
mod packet_wait;
use std::{
    io::{self, ErrorKind, Write},
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use crate::{
    controls::Controls,
    listening::{Listening, Output as AudioOutput},
    video::Video,
};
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
const SCTP_CAPACITY: usize = 2 * 1024 * 1024;
const MAX_PICTURE: usize = 4 * 1024 * 1024; // The browser's frame assembly limit.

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
    sync: Option<ChannelId>,
}

struct Quality {
    mode: &'static str,
    preference: Option<Pathway>,
    webcodecs: bool,
    cap: u32,
    size: usize,
    rate: u32,
    // Shift registers of one-second observations. Missing feedback is neutral.
    good: u16,
    bad: u8,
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
        let cap = msg["mbps"].as_u64().unwrap_or(self.cap.into()).clamp(8, 40) as u32;
        if (self.mode, self.preference, self.webcodecs, self.cap) != (mode, prefer, wc, cap) {
            self.mode = mode;
            self.preference = prefer;
            self.webcodecs = wc;
            self.cap = cap;
            self.size = if mode == "auto" { 3 } else { self.ceiling() };
            self.rate = TARGETS[self.size].min(cap);
            self.reset(Instant::now());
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
    fn reset(&mut self, now: Instant) {
        self.good = 0;
        self.bad = 0;
        self.changed = now;
    }
    // Encoder restarts cost a keyframe. Avoid changing on isolated loss or
    // during warmup. Step bitrate down before sacrificing desktop resolution.
    fn adapt(&mut self, current: Setting, congested: bool, healthy: bool, now: Instant) {
        if now.saturating_duration_since(self.changed) < SECOND * 3 {
            return;
        }
        // Tolerate two lost reports or spikes. Recurring trouble separated by
        // a clean sample should still adapt. Recover more slowly than we cut.
        self.bad = ((self.bad << 1) | u8::from(congested)) & 0b11111;
        self.good = ((self.good << 1) | u16::from(healthy && !congested)) & 0xfff;
        if self.bad.count_ones() >= 3 {
            self.size = current.size;
            let floor = MINIMUMS[self.size].min(self.cap);
            if current.mbps > floor {
                self.rate = (current.mbps * 2 / 3).max(floor);
            } else if self.size > 0 {
                self.size -= 1;
                self.rate = current.mbps.min(TARGETS[self.size]);
            }
            self.reset(now);
        } else if healthy && self.bad == 0 && self.good.count_ones() >= 10 {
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
            self.reset(now);
        }
    }
}

// Capture validation and teardown can both take several seconds. A single
// outstanding replacement keeps the old stream live while probing the new one.
struct Capture {
    active: Option<(Setting, Video)>,
    pending: Option<(Setting, Receiver<Result<Video>>)>,
    window: Option<usize>,
    switching: bool,
    changed: Instant,
    last_frame: Instant,
    retry: u8,
    smooth_since: Option<Instant>,
    smooth_frames: u32,
}
impl Capture {
    fn new(now: Instant) -> Self {
        Self {
            active: None,
            pending: None,
            window: None,
            switching: false,
            changed: now,
            last_frame: now,
            retry: 0,
            smooth_since: None,
            smooth_frames: 0,
        }
    }
    fn allow_retry(&mut self) -> bool {
        if self.retry >= 2 {
            return false;
        }
        self.retry += 1;
        self.smooth_since = None;
        self.smooth_frames = 0;
        true
    }
    fn observed_frame(&mut self, now: Instant) {
        if self.retry > 0 {
            if now.saturating_duration_since(self.last_frame) > Duration::from_millis(500) {
                self.smooth_since = None;
                self.smooth_frames = 0;
            }
            let start = *self.smooth_since.get_or_insert(now);
            self.smooth_frames += 1;
            // A single startup IDR is not evidence of a recovered encoder.
            if now.saturating_duration_since(start) >= SECOND * 10 && self.smooth_frames >= 300 {
                self.retry = 0;
            }
        }
        self.last_frame = now;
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
        let window = self.window;
        thread::spawn(move || {
            let started = if test {
                Video::synthetic(&path, w, h, setting.mbps, setting.codec())
            } else if let Some(hwnd) = window {
                Video::window(&path, w, h, setting.mbps, setting.codec(), hwnd)
            } else {
                Video::start(&path, w, h, setting.mbps, setting.codec())
            };
            let _ = tx.send(started);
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
    budget: usize,
    offset: usize,
    data: Vec<u8>,
}

// About 80 ms of video, with room for at least four fragments at low rates.
// The rest of the shared SCTP buffer remains available to control replies.
fn video_budget(mbps: u32) -> usize {
    (mbps as usize * 10_000).clamp(64 * 1024, 384 * 1024)
}
enum Progress {
    Blocked,
    Partial,
    Complete(usize),
}
#[derive(Default)]
struct Framer {
    waiting_for_idr: bool,
    pressure: bool,
    packet: Option<Packet>,
}
impl Framer {
    fn discard(&mut self) {
        self.pressure = true;
        self.waiting_for_idr = true;
        self.packet = None;
    }
    fn begin(&mut self, ms: u32, mbps: u32, data: Vec<u8>) -> bool {
        if data.is_empty() || data.len() > MAX_PICTURE {
            self.discard();
            return false;
        }
        let key = data
            .windows(4)
            .any(|s| s[..3] == [0, 0, 1] && s[3] & 31 == 5);
        if self.waiting_for_idr && !key {
            return false;
        }
        self.packet = Some(Packet {
            ms,
            key,
            budget: video_budget(mbps),
            offset: 0,
            data,
        });
        self.waiting_for_idr = false;
        true
    }
    fn can_write(&mut self, queued: usize, ms: u32) -> bool {
        let Some(p) = &self.packet else { return false };
        // A partial picture is safe to abandon because the next first-chunk
        // flag resets browser assembly. Only resume on a fresh keyframe.
        if ms.wrapping_sub(p.ms) > 200 {
            self.discard();
            return false;
        }
        let fragment = (p.data.len() - p.offset).min(CHUNK) + 5;
        queued.saturating_add(fragment) <= p.budget
    }
    // One mutation per str0m poll cycle, even on a large IDR.
    fn advance(&mut self, rtc: &mut Rtc, id: ChannelId, ms: u32) -> Result<Progress> {
        let mut channel = rtc.channel(id).context("Frame channel closed")?;
        if !self.can_write(channel.buffered_amount(), ms) {
            return Ok(Progress::Blocked);
        }
        let p = self.packet.as_mut().context("Missing picture")?;
        let end = (p.offset + CHUNK).min(p.data.len());
        let last = end == p.data.len();
        let mut chunk = Vec::with_capacity(end - p.offset + 5);
        chunk.push(((p.offset == 0) as u8) | ((last as u8) << 1) | ((p.key as u8) << 2));
        chunk.extend_from_slice(&p.ms.to_be_bytes());
        chunk.extend_from_slice(&p.data[p.offset..end]);
        if !channel.write(true, &chunk)? {
            self.discard();
            return Ok(Progress::Blocked);
        }
        p.offset = end;
        if last {
            self.packet = None;
            return Ok(Progress::Complete(end));
        }
        Ok(Progress::Partial)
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
    audio: Listening,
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
            Some("syncPing") => {
                let recv = self.origin.elapsed().as_secs_f64() * 1000.0;
                let id = msg["id"].as_f64().context("Invalid clock probe")?;
                return Ok(Some(json!({"t":"syncPong","id":id,"recv":recv,
                    "send":self.origin.elapsed().as_secs_f64()*1000.0})));
            }
            Some("feedback") => self.metrics.feedback = Some(msg.clone()),
            Some("windowVideo") => {
                let ctrl = self
                    .controls
                    .as_mut()
                    .context("Window capture disabled during local test")?;
                let on = msg["on"].as_bool().context("Invalid source selection")?;
                ensure!(
                    !self.capture.switching
                        && self.capture.pending.is_none()
                        && self.capture.active.is_some(),
                    "Wait for the current video change, then try again."
                );
                if self.capture.window.is_some() == on {
                    return Ok(Some(json!({"t":"windowVideo","on":on})));
                }
                let window = ctrl.window_source(on)?;
                // A source switch is a hard cut. Neither an encoder fallback nor
                // a pending quality change may resume streaming the old source.
                let mut next = Capture::new(Instant::now());
                next.window = window;
                next.switching = true;
                let old = std::mem::replace(&mut self.capture, next);
                thread::spawn(move || drop(old));
                self.framer = Framer::default();
                self.metrics = Metrics::default();
            }
            Some("audio") => {
                let reply = self
                    .audio
                    .select(
                        msg,
                        self.ffmpeg,
                        self.controls.is_none(),
                        self.tracks.audio.is_some(),
                        self.tracks.sync.is_some(),
                        self.origin,
                    )
                    .unwrap_or_else(|e| self.audio.failed(e));
                return Ok(Some(reply));
            }
            Some("audioDelay") => self.audio.adjust(msg)?,
            _ if self.capture.switching => return Ok(None),
            Some("quality") => {
                self.quality.set(msg)?;
                self.ready = Some(Instant::now());
            }
            _ => {
                return self
                    .controls
                    .as_mut()
                    .context("Input disabled during local test")?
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
                if name == "sync" {
                    ensure!(
                        self.tracks.sync.is_none()
                            && !config.ordered
                            && matches!(
                                config.reliability,
                                Reliability::MaxRetransmits { retransmits: 0 }
                            ),
                        "Expected one unordered live audio channel"
                    );
                    self.tracks.sync = Some(id);
                    return Ok(true);
                }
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
            Event::ChannelClose(id) if self.tracks.sync == Some(id) => {
                self.tracks.sync = None;
                if let Some(control) = self.tracks.control {
                    if self.audio.is_synchronized() {
                        send(
                            rtc,
                            control,
                            self.audio
                                .failed(anyhow::anyhow!("Audio link closed. Reconnect to sync.")),
                        )?;
                    }
                }
            }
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
        // Some receivers can decode at 60 Hz while falling behind in presentation.
        // Hysteresis filters individual compositor scheduling spikes.
        let presented = fb["submitted"].as_f64();
        let pressure = std::mem::take(&mut self.framer.pressure);
        let actual = m.bytes as f64 * 8.0 / seconds / 1e6;
        let delivery_problem = actual > 6.
            && fb["actualMbps"]
                .as_f64()
                .is_some_and(|v| v > 0. && v < actual * 0.65);
        let congested = pressure
            || fb["audioGaps"].as_f64().is_some_and(|g| g > 0.03)
            || delivery_problem
            || loss.is_some_and(|v| v > 0.015)
            || rtt.is_some_and(|v| v > 55.)
            || fb["dropped"].as_f64().is_some_and(|v| v > 0.06)
            || fps < 42.
            || (fps > 55. && presented.is_some_and(|v| v < 51.))
            || (fps > 50. && client.is_some_and(|v| v < 42.));
        let healthy = client.is_some_and(|v| v >= 55.)
            && presented.is_none_or(|v| v >= 56.)
            && fps >= 55.
            && rtt.is_some_and(|v| (0.0..24.).contains(&v))
            && loss.unwrap_or(0.) <= 0.003;
        if self.capture.pending.is_none() {
            self.quality.adapt(*s, congested, healthy, now);
        }
        let (width, height) = SIZES[s.size];
        send(
            rtc,
            id,
            json!({"t":"stats","width":width,"height":height,"mode":self.quality.mode,
            "transport":s.transport(),"codec":s.codec(),"mbps":s.mbps,"encoder":encoder.encoder(),
            "actualMbps":(actual*10.0).round()/10.0,"fps":fps.round(),
            "limited":s.size<self.quality.size,"audio":self.audio.active(),"rtt":rtt,"loss":loss}),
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
                self.quality.reset(now);
                self.framer = Framer {
                    waiting_for_idr: true,
                    ..Default::default()
                };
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
                if std::mem::take(&mut self.capture.switching) {
                    send(
                        rtc,
                        id,
                        json!({"t":"windowVideo","on":self.capture.window.is_some()}),
                    )?;
                }
                return Ok(true);
            }
            Ok(false) => {}
            Err(e) => {
                if self.capture.window.is_some()
                    && setting.path != Pathway::Hevc
                    && self.capture.active.is_none()
                {
                    send(
                        rtc,
                        id,
                        json!({"t":"error","message":"Window video failed. Check FFmpeg gfxcapture and reconnect."}),
                    )?;
                    return Err(e);
                }
                if setting.path == Pathway::Hevc {
                    self.tracks.hevc = None;
                } else if setting.size > 0 {
                    self.quality.size = setting.size - 1;
                    self.quality.rate = TARGETS[setting.size - 1];
                } else {
                    return Err(e);
                }
                self.quality.reset(now);
                if !self.capture.switching {
                    send(
                        rtc,
                        id,
                        json!({"t":"error","message":format!("Encoder unavailable, trying a fallback. {e}")}),
                    )?;
                }
                return Ok(true);
            }
        }
        if now - self.last_report >= SECOND {
            self.report(rtc, id, now)?;
            return Ok(true);
        }
        let ms = (now - self.origin).as_millis() as u64;
        if let Some((mid, pt)) = self.tracks.audio {
            match self.audio.poll(self.ffmpeg, self.origin) {
                Ok(AudioOutput::Timed(block)) => {
                    let mut channel = rtc
                        .channel(self.tracks.sync.context("Audio channel missing")?)
                        .context("Audio channel closed")?;
                    // Five milliseconds per block. Never queue old sound behind a stalled link.
                    if channel.buffered_amount() > 12 * 972 || !channel.write(true, &block)? {
                        self.framer.pressure = true;
                    }
                    return Ok(true);
                }
                Ok(AudioOutput::Packet(wall, stamp, bytes)) => {
                    rtc.writer(mid).context("Audio sender unavailable")?.write(
                        pt,
                        wall,
                        MediaTime::from_millis(stamp),
                        bytes,
                    )?;
                    return Ok(true);
                }
                Ok(AudioOutput::State(v)) => {
                    send(rtc, id, v)?;
                    return Ok(true);
                }
                Ok(AudioOutput::Idle) => {}
                Err(e) => {
                    send(rtc, id, self.audio.failed(e))?;
                    return Ok(true);
                }
            }
        }
        if let Some(ch) = self.tracks.frames.filter(|_| self.framer.packet.is_some()) {
            return match self.framer.advance(rtc, ch, ms as u32)? {
                Progress::Blocked => Ok(false),
                Progress::Partial => Ok(true),
                Progress::Complete(bytes) => {
                    self.metrics.bytes += bytes as u64;
                    self.metrics.frames += 1;
                    Ok(true)
                }
            };
        }
        let Some((s, video)) = self.capture.active.as_mut() else {
            return Ok(false);
        };
        let data = match video.try_frame() {
            Ok(Some(frame)) => frame,
            Ok(None) if now - self.capture.last_frame < SECOND * 6 => return Ok(false),
            _ => {
                ensure!(self.capture.allow_retry(), "Display capture stopped");
                let old = self.capture.active.take();
                thread::spawn(move || drop(old));
                return Ok(false);
            }
        };
        let s = *s;
        self.capture.observed_frame(now);
        let bytes = data.len();
        if s.path == Pathway::Frames {
            if self.tracks.frames.is_none() {
                return Ok(false);
            }
            return Ok(self.framer.begin(ms as u32, s.mbps, data));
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

fn parse_offer(offer: &str) -> Result<(Offer, SdpOffer)> {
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
    Ok((caps, SdpOffer::from_sdp_string(&sdp)?))
}

pub fn validate_replacement(offer: &str) -> Result<()> {
    parse_offer(offer)
        .map(|_| ())
        .context("Invalid reconnect offer")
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
    let (caps, incoming) = parse_offer(offer)?;
    let socket =
        UdpSocket::bind((local, port)).context("Cannot bind the private WebRTC UDP socket")?;
    let addr = socket.local_addr()?;
    socket.set_nonblocking(true)?;
    let mut config = RtcConfig::new()
        .set_ice_lite(true)
        .clear_codecs()
        .enable_opus(caps.audio, false)
        .enable_h265(caps.hevc.is_some())
        .set_sctp_max_buffered_amount(SCTP_CAPACITY)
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
        audio: Listening::default(),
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
    let mut received = false;
    let mut wake = packet_wait::PacketWait::new(socket);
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
        // Alternate inbound work with media. Even a multi-chunk keyframe
        // yields to queued input and SCTP acknowledgements between chunks.
        // A burst of received packets must also yield to the lock watchdog.
        let ticked = std::mem::take(&mut received);
        if ticked && session.tick(rtc, now)? {
            continue;
        }
        match socket.recv_from(&mut buf) {
            Ok((n, source)) if source.ip() == IpAddr::V4(peer) => {
                received = true;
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
            Ok(_) => received = true,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if ticked || !session.tick(rtc, now)? {
                    let delay = due
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(1));
                    if !delay.is_zero() && wake.as_ref().and_then(|w| w.wait(delay)).is_none() {
                        wake = None;
                        thread::sleep(delay);
                    }
                }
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
    fn malformed_replacement_is_rejected_before_stopping_the_worker() {
        assert!(validate_replacement("").is_err());
        assert!(validate_replacement(&OFFER.replace("recvonly", "sendrecv")).is_err());
        assert!(validate_replacement(&"x".repeat(128 * 1024 + 1)).is_err());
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
        let start = Instant::now();
        let mut q = Quality::new(start);
        let current = Setting {
            size: 3,
            mbps: 25,
            path: Pathway::Avc,
        };
        for i in 1..=4 {
            q.adapt(current, true, false, start + SECOND * i);
        }
        assert_eq!(q.rate, 25);
        q.adapt(current, true, false, start + SECOND * 5);
        assert_eq!((q.size, q.rate), (3, 16));
        for i in 6..=10 {
            q.adapt(
                Setting { mbps: 8, ..current },
                true,
                false,
                start + SECOND * i,
            )
        }
        assert_eq!(q.size, 2);
        for i in 11..=24 {
            q.adapt(
                Setting {
                    size: 2,
                    mbps: 18,
                    ..current
                },
                false,
                i != 15 && i != 20,
                start + SECOND * i,
            )
        }
        assert_eq!((q.size, q.rate), (3, 25));
    }

    #[test]
    fn transient_stalls_do_not_throw_away_resolution() {
        let t = Instant::now();
        let mut q = Quality::new(t);
        let current = Setting {
            size: 3,
            mbps: 25,
            path: Pathway::Frames,
        };
        for i in 3..=10 {
            let bad = matches!(i, 3 | 4);
            q.adapt(current, bad, !bad, t + SECOND * i);
        }
        assert_eq!((q.size, q.rate), (3, 25));
        for i in 11..=15 {
            let bad = i % 2 == 1;
            q.adapt(current, bad, !bad, t + SECOND * i);
        }
        assert_eq!((q.size, q.rate), (3, 16));
        let reduced = Setting {
            mbps: 16,
            ..current
        };
        for i in 16..=29 {
            q.adapt(reduced, false, false, t + SECOND * i);
        }
        assert_eq!((q.size, q.rate), (3, 16));
        for i in 30..=39 {
            q.adapt(reduced, false, true, t + SECOND * i);
        }
        assert_eq!((q.size, q.rate), (3, 20));
    }

    #[test]
    fn stale_partial_picture_waits_for_a_new_keyframe() {
        let key = vec![0, 0, 0, 1, 0x65];
        let delta = vec![0, 0, 1, 0x41];
        let mut f = Framer::default();
        let mut large = key.clone();
        large.resize(512 * 1024, 0);
        let start = u32::MAX - 20;
        assert!(f.begin(start, 25, large));
        assert!(f.can_write(0, start));
        f.packet.as_mut().unwrap().offset = CHUNK;
        assert!(!f.can_write(video_budget(25), 30));
        assert!(f.can_write(0, 60));
        assert!(!f.can_write(0, 190));
        assert!(f.pressure && f.waiting_for_idr && f.packet.is_none());
        assert!(!f.begin(191, 25, delta));
        assert!(f.begin(192, 25, key));
        assert!(!f.waiting_for_idr);
        assert!(video_budget(8) < video_budget(25));
        assert!(video_budget(40) + 65536 < SCTP_CAPACITY);
    }

    #[test]
    fn capture_retry_budget_requires_sustained_recovery() {
        let t = Instant::now();
        let mut c = Capture::new(t);
        assert!(c.allow_retry());
        c.observed_frame(t);
        c.observed_frame(t + SECOND * 20);
        assert!(c.allow_retry());
        assert!(!c.allow_retry());
        for i in 0..=499 {
            c.observed_frame(t + SECOND * 21 + Duration::from_millis(i * 20));
        }
        assert!(!c.allow_retry());
        c.observed_frame(t + SECOND * 31);
        assert!(c.allow_retry());
        assert!(c.allow_retry());
        assert!(!c.allow_retry());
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
