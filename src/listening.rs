//! Routing lives only for the authenticated session. Windows audio and a
//! consented browser tab are mutually exclusive sources, including on errors.
use crate::{
    mirror::Mirror,
    routing::Route,
    sound::{Audio, Packet, FRAME_MS},
    tab::Tab,
    worker,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{self, Write},
    path::Path,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Listening {
    request: Option<u64>,
    opening: Option<JoinHandle<Result<Mirror>>>,
    pending: Option<(u32, bool, Instant)>,
    synchronized: Option<Synchronized>,
    source: Option<Audio>,
    muted: bool,
    tab: Option<Tab>,
    clock: Clock,
}

struct Synchronized {
    route: Option<Route>,
    mirror: Mirror,
    generation: u32,
}

pub enum Output {
    Timed(Vec<u8>),
    Packet(Instant, u64, Vec<u8>),
    State(Value),
    Idle,
}

// One RTP timeline per session. Clock whole 480-sample blocks, preserving
// skips. Restart on gaps in WASAPI loopback (e.g. YouTube paused).
#[derive(Default)]
struct Clock {
    prev: Option<u64>,
    last: Option<u64>,
}

impl Clock {
    fn stamp(&mut self, origin: Instant, p: &Packet) -> (Instant, u64) {
        let captured = (p.captured - origin).as_millis() as u64;
        let start = captured.saturating_sub(FRAME_MS);
        let mut ms = start;
        if let Some(last) = self.last {
            if let Some(prev) = self.prev {
                let expected = last + (p.index - prev) * FRAME_MS;
                if start <= expected + 3 * FRAME_MS {
                    ms = expected;
                }
            }
            ms = ms.max(last + FRAME_MS);
        }
        self.prev = Some(p.index);
        self.last = Some(ms);
        (origin + Duration::from_millis(ms.min(captured)), ms)
    }
}

fn advertise(invitation: Value) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{}", json!({"tab":invitation}))?;
    out.flush()?;
    Ok(())
}

fn loopback(ffmpeg: &Path, test: bool) -> Result<Audio> {
    if test {
        #[cfg(feature = "lab")]
        return Audio::synthetic(ffmpeg);
        #[cfg(not(feature = "lab"))]
        bail!("Simulation not included");
    }
    Audio::start(ffmpeg)
}

fn delay(msg: &Value) -> Result<u16> {
    let ms = msg["delay"]
        .as_u64()
        .filter(|x| *x <= 500)
        .context("Use a laptop delay from 0 to 500 ms")?;
    Ok(ms as u16)
}

impl Listening {
    pub fn is_synchronized(&self) -> bool {
        self.synchronized.is_some() || self.pending.is_some()
    }
    pub fn active(&self) -> bool {
        self.source.is_some() || self.synchronized.is_some()
    }
    fn status(&self) -> Value {
        if let Some(s) = &self.synchronized {
            return json!({"t":"audio","route":"sync","enabled":true,"generation":s.generation,"request":self.request});
        }
        let route = if self.tab.is_some() {
            "tab"
        } else if self.muted {
            "phone"
        } else if self.active() {
            "both"
        } else {
            "laptop"
        };
        json!({"t":"audio","route":route,"enabled":self.active(),"request":self.request})
    }
    fn stop(&mut self) -> Result<()> {
        // An outstanding preparation can finish, but will never route audio.
        self.pending = None;
        if let Some(mut s) = self.synchronized.take() {
            if let Some(route) = &mut s.route {
                route.close()?;
            }
        }
        let had_tab = self.tab.take().is_some();
        self.source = None;
        self.clock.prev = None;
        if std::mem::take(&mut self.muted) {
            worker::request_mute(false)?;
        }
        if had_tab {
            advertise(Value::Null)?;
        }
        Ok(())
    }
    pub fn failed(&mut self, error: anyhow::Error) -> Value {
        let stopped = self.stop();
        let mut state = self.status();
        state["error"] = Value::String(stopped.err().unwrap_or(error).to_string());
        state
    }
    pub fn adjust(&self, msg: &Value) -> Result<()> {
        self.tab
            .as_ref()
            .context("Start tab sync first")?
            .set_delay(delay(msg)?);
        Ok(())
    }
    pub fn select(
        &mut self,
        msg: &Value,
        ffmpeg: &Path,
        test: bool,
        negotiated: bool,
        timed_channel: bool,
        origin: Instant,
    ) -> Result<Value> {
        // Tag delayed startup, device and tab events as well as direct replies.
        self.request = msg["request"].as_u64();
        let route = match msg.get("route") {
            Some(r) => r.as_str().context("Invalid audio output")?,
            None => {
                if msg["enabled"].as_bool().context("Invalid audio toggle")? {
                    "both"
                } else {
                    "laptop"
                }
            }
        };
        ensure!(
            route == "laptop" || negotiated,
            "Reconnect with an Opus audio track"
        );
        match route {
            "laptop" => self.stop()?,
            "sync" => {
                ensure!(timed_channel, "Reconnect to start synchronized audio");
                let generation = u32::try_from(
                    msg["generation"]
                        .as_u64()
                        .context("Missing audio generation")?,
                )?;
                self.stop()?;
                ensure!(
                    self.opening.is_none(),
                    "Audio setup is finishing. Retry Both in a moment."
                );
                // Never stall the video and input loop on cold WASAPI devices.
                self.opening = Some(
                    thread::Builder::new()
                        .spawn(move || Mirror::prepare(origin, generation, test))?,
                );
                self.pending = Some((generation, test, Instant::now()));
                return Ok(json!({"t":"syncStarting","generation":generation}));
            }
            "both" | "phone" => {
                if self.tab.is_some() || self.is_synchronized() {
                    self.stop()?;
                }
                if self.source.is_none() {
                    self.source = Some(loopback(ffmpeg, test)?);
                }
                let mute = route == "phone";
                if self.muted != mute {
                    worker::request_mute(mute)?;
                    self.muted = mute;
                }
            }
            "tab" => {
                let ms = delay(msg)?;
                if let Some(tab) = &self.tab {
                    tab.set_delay(ms);
                } else {
                    self.stop()?;
                    let (tab, invitation) = Tab::listen(ms)?;
                    self.tab = Some(tab);
                    advertise(invitation)?;
                }
            }
            _ => bail!("Unknown audio output"),
        }
        Ok(self.status())
    }
    pub fn poll(&mut self, ffmpeg: &Path, origin: Instant) -> Result<Output> {
        if self
            .pending
            .is_some_and(|(_, _, start)| start.elapsed() > Duration::from_secs(8))
        {
            bail!("Windows audio did not open in time. Try Both again.");
        }
        if self.opening.as_ref().is_some_and(JoinHandle::is_finished) {
            let result = self.opening.take().unwrap().join();
            if let Some((generation, test, _)) = self.pending.take() {
                let mirror =
                    result.map_err(|_| anyhow::anyhow!("Windows audio setup stopped"))??;
                mirror.play()?;
                let route = if test {
                    None
                } else {
                    Some(Route::start(mirror.speaker_name(), mirror.cable_name())?)
                };
                self.synchronized = Some(Synchronized {
                    route,
                    mirror,
                    generation,
                });
                return Ok(Output::State(self.status()));
            }
        }
        if let Some(sync) = &mut self.synchronized {
            if let Some(route) = &mut sync.route {
                route.check()?;
            }
            return Ok(sync.mirror.try_block()?.map_or(Output::Idle, Output::Timed));
        }
        if let Some(tab) = &mut self.tab {
            if let Some(pcm) = tab.poll()? {
                self.source = Some(Audio::from_tab(ffmpeg, pcm)?);
                return Ok(Output::State(self.status()));
            }
        }
        if let Some(audio) = &mut self.source {
            if let Some(p) = audio.try_frame()? {
                let (clock, ms) = self.clock.stamp(origin, &p);
                return Ok(Output::Packet(clock, ms, p.bytes));
            }
        }
        Ok(Output::Idle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancelled_preparation_cannot_change_a_newer_route() -> Result<()> {
        let mut audio = Listening::default();
        let origin = Instant::now();
        let ffmpeg = Path::new("");
        let start = json!({"route":"sync","generation":7,"request":7});
        assert!(audio
            .select(&start, ffmpeg, true, true, false, origin)
            .is_err());
        assert_eq!(
            audio.select(&start, ffmpeg, true, true, true, origin)?["t"],
            "syncStarting"
        );
        assert!(audio.is_synchronized());
        let off = audio.select(
            &json!({"route":"laptop","request":8}),
            ffmpeg,
            true,
            true,
            true,
            origin,
        )?;
        assert_eq!(off["request"], 8);
        assert!(!audio.is_synchronized());
        while audio.opening.is_some() {
            assert!(origin.elapsed() < Duration::from_secs(2));
            assert!(matches!(audio.poll(ffmpeg, origin)?, Output::Idle));
            thread::yield_now();
        }
        assert!(!audio.active());
        assert_eq!(audio.status()["route"], "laptop");
        Ok(())
    }
    #[test]
    fn packet_clock_tolerates_jitter_drops_silence_and_restarts() {
        let origin = Instant::now();
        let mut c = Clock::default();
        for (index, captured, expected) in
            [(1, 100, 90), (2, 111, 100), (4, 129, 120), (5, 940, 930)]
        {
            let p = Packet {
                index,
                captured: origin + Duration::from_millis(captured),
                bytes: vec![],
            };
            let (wall, ms) = c.stamp(origin, &p);
            assert_eq!(ms, expected);
            assert!(wall <= p.captured);
        }
        c.prev = None;
        assert_eq!(
            c.stamp(
                origin,
                &Packet {
                    index: 0,
                    captured: origin + Duration::from_millis(941),
                    bytes: vec![]
                }
            )
            .1,
            940
        );
    }
    #[test]
    fn tab_delay_has_a_bounded_integer_range() {
        for v in [json!(-1), json!(501), json!(1.2), json!("5"), Value::Null] {
            assert!(delay(&json!({"delay":v})).is_err());
        }
        for d in [0, 55, 500] {
            assert_eq!(delay(&json!({"delay":d})).unwrap(), d)
        }
    }
}
