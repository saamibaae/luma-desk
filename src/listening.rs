//! Routing lives only for the authenticated session. Windows audio and a
//! consented browser tab are mutually exclusive sources, including on errors.
use crate::{
    sound::{Audio, Packet, FRAME_MS},
    tab::Tab,
    worker,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{self, Write},
    path::Path,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Listening {
    source: Option<Audio>,
    muted: bool,
    tab: Option<Tab>,
    clock: Clock,
}

pub enum Output {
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
    pub fn active(&self) -> bool {
        self.source.is_some()
    }
    fn status(&self) -> Value {
        let route = if self.tab.is_some() {
            "tab"
        } else if self.muted {
            "phone"
        } else if self.active() {
            "both"
        } else {
            "laptop"
        };
        json!({"t":"audio","route":route,"enabled":self.active()})
    }
    fn stop(&mut self) -> Result<()> {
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
    ) -> Result<Value> {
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
            "both" | "phone" => {
                if self.tab.is_some() {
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
