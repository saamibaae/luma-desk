//! Synchronized local playback and phone PCM. Only the named WASAPI render
//! endpoint is looped back. Both streams stay pinned to their original devices.
use anyhow::{bail, ensure, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat, SupportedStreamConfig,
};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{sync_channel, Receiver, TryRecvError},
        Arc,
    },
    time::Instant,
};

const CABLE: &str = "CABLE Input (VB-Audio Virtual Cable)";
const LEAD_MS: f64 = 100.0;
const FRAMES: usize = 240;
const FRAME_MS: f64 = 1000.0 / 48_000.0;
const BLOCK_MS: f64 = FRAMES as f64 * FRAME_MS;
const PACKET: usize = 12 + FRAMES * 4;
type Stereo = [f32; 2];

fn elapsed_ms(origin: Instant) -> f64 {
    origin.elapsed().as_secs_f64() * 1000.0
}

#[derive(Clone, Copy)]
struct Block {
    target: f64,
    samples: [[i16; 2]; FRAMES],
}

impl Block {
    fn empty(target: f64) -> Self {
        Self {
            target,
            samples: [[0; 2]; FRAMES],
        }
    }

    fn packet(&self, generation: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(PACKET);
        out.extend_from_slice(&generation.to_le_bytes());
        out.extend_from_slice(&self.target.to_le_bytes());
        for [left, right] in &self.samples {
            out.extend_from_slice(&left.to_le_bytes());
            out.extend_from_slice(&right.to_le_bytes());
        }
        out
    }
}

// A callback timestamp is a measurement of the first frame, not a new
// timeline. Absorb scheduling jitter slowly, but rebase after real gaps.
#[derive(Default)]
struct Clock {
    next: Option<f64>,
}

impl Clock {
    fn buffer(&mut self, observed: f64, count: usize, rate: u32) -> (f64, f64, bool) {
        let nominal = 1000.0 / f64::from(rate);
        let span = nominal * count as f64;
        let gap = self.next.is_none_or(|next| (next - observed).abs() > 25.0);
        let start = if gap {
            observed
        } else {
            self.next.unwrap_or(observed)
        };
        let slew = ((observed - start) * 0.02).clamp(-span * 0.0015, span * 0.0015);
        let step = nominal + slew / count.max(1) as f64;
        self.next = Some(start + span + slew);
        (start, step, gap)
    }
}

fn interpolate(a: Stereo, b: Stereo, fraction: f32) -> Stereo {
    [
        a[0] + (b[0] - a[0]) * fraction,
        a[1] + (b[1] - a[1]) * fraction,
    ]
}

fn quantize(x: f32) -> i16 {
    if x.is_finite() {
        (x.clamp(-1.0, 1.0) * 32768.0).round() as i16
    } else {
        0
    }
}

// Resample from the observed cable clock onto a uniform 48 kHz timeline.
// Retain the final sample across callbacks to interpolate at the boundary.
struct Packer {
    clock: Clock,
    previous: Stereo,
    next: f64,
    used: usize,
    partial: Block,
}

impl Packer {
    fn new() -> Self {
        Self {
            clock: Clock::default(),
            previous: [0.0; 2],
            next: 0.0,
            used: 0,
            partial: Block::empty(0.0),
        }
    }

    fn push<T: Sample>(
        &mut self,
        raw: &[T],
        channels: usize,
        rate: u32,
        observed: f64,
        mut emit: impl FnMut(Block),
    ) where
        f32: FromSample<T>,
    {
        let (start, step, reset) = self.clock.buffer(observed, raw.len() / channels, rate);
        if reset {
            self.used = 0;
            self.next = start;
        }
        for (i, pair) in raw.chunks_exact(channels).enumerate() {
            let current = [
                f32::from_sample(pair[0]),
                f32::from_sample(pair[channels - 1]),
            ];
            let at = start + step * i as f64;
            if reset && i == 0 {
                self.previous = current;
            }
            // Supported rates produce at most two samples per input frame.
            while self.next <= at + 1e-7 {
                let fraction = (1.0 - (at - self.next) / step).clamp(0.0, 1.0);
                if self.used == 0 {
                    self.partial.target = self.next + LEAD_MS;
                }
                self.partial.samples[self.used] =
                    interpolate(self.previous, current, fraction as f32).map(quantize);
                self.used += 1;
                self.next += FRAME_MS;
                if self.used == FRAMES {
                    emit(self.partial);
                    self.used = 0;
                }
            }
            self.previous = current;
        }
    }
}

struct Player {
    clock: Clock,
    queue: Receiver<Block>,
    current: Option<Block>,
    following: Option<Block>,
}

impl Player {
    fn new(queue: Receiver<Block>) -> Self {
        Self {
            clock: Clock::default(),
            queue,
            current: None,
            following: None,
        }
    }

    fn sample(&mut self, time: f64) -> Option<Stereo> {
        loop {
            if self.current.is_none() {
                self.current = self.following.take().or_else(|| self.queue.try_recv().ok());
            }
            let block = self.current.as_ref()?;
            let age = time - block.target;
            // Treat sub-nanosecond rounding differences at a block boundary
            // as the same sample, not a one-frame gap.
            if age < -1e-6 {
                return Some([0.0; 2]);
            }
            if age >= BLOCK_MS - 1e-6 {
                self.current = None;
                continue;
            }
            let pos = age.max(0.0) / FRAME_MS;
            let i = (pos as usize).min(FRAMES - 1);
            let a = block.samples[i];
            let b = if i + 1 < FRAMES {
                block.samples[i + 1]
            } else {
                if self.following.is_none() {
                    self.following = self.queue.try_recv().ok();
                }
                self.following
                    .as_ref()
                    .filter(|b| (b.target - block.target - BLOCK_MS).abs() < 0.01)
                    .map_or(a, |b| b.samples[0])
            };
            return Some(
                interpolate(a.map(f32::from), b.map(f32::from), pos.fract() as f32)
                    .map(|x| x / 32768.0),
            );
        }
    }

    fn render<T: Sample + FromSample<f32>>(
        &mut self,
        raw: &mut [T],
        channels: usize,
        rate: u32,
        observed: f64,
    ) {
        raw.fill(T::EQUILIBRIUM);
        let (start, step, _) = self.clock.buffer(observed, raw.len() / channels, rate);
        for (i, pair) in raw.chunks_exact_mut(channels).enumerate() {
            // Never wait for the capture thread. An empty queue leaves the
            // remaining samples silent and is retried at the next callback.
            let Some([left, right]) = self.sample(start + i as f64 * step) else {
                break;
            };
            if channels == 1 {
                pair[0] = T::from_sample((left + right) * 0.5);
            } else {
                pair[0] = T::from_sample(left);
                pair[1] = T::from_sample(right);
            }
        }
    }
}

fn check_format(config: &SupportedStreamConfig, name: &str) -> Result<()> {
    ensure!(
        matches!(config.channels(), 1 | 2)
            && matches!(config.sample_rate().0, 44_100 | 48_000)
            && matches!(
                config.sample_format(),
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::I32
            ),
        "Set {name} to stereo 44.1 or 48 kHz in Windows sound settings."
    );
    Ok(())
}

fn check_speaker(name: &str) -> Result<()> {
    let lower = name.to_ascii_lowercase();
    ensure!(
        !name.is_empty()
            && !lower.contains("vb-audio")
            && !lower.contains("cable input")
            && !lower.contains("voicemeeter"),
        "Choose physical speakers as the Windows default before starting Both."
    );
    Ok(())
}

struct Health {
    failed: AtomicBool,
    last_playback: AtomicU64,
}

struct Devices {
    input: cpal::platform::WasapiStream,
    output: cpal::platform::WasapiStream,
    health: Arc<Health>,
    blocks: Receiver<Block>,
}

enum Source {
    Live(Devices),
    Lab { next: f64 },
}

pub struct Mirror {
    origin: Instant,
    generation: u32,
    speaker: String,
    cable: String,
    source: Source,
}

impl Mirror {
    pub fn prepare(origin: Instant, generation: u32, test: bool) -> Result<Self> {
        // The lab never calls a host or opens any device, even in a build
        // without the lab UI. It only returns synthetic blocks to the caller.
        if test {
            return Ok(Self {
                origin,
                generation,
                speaker: "Synthetic speaker".into(),
                cable: "Synthetic cable".into(),
                source: Source::Lab {
                    next: elapsed_ms(origin),
                },
            });
        }
        let host = cpal::platform::WasapiHost::new()?;
        let speaker = host
            .default_output_device()
            .context("No default Windows speaker")?;
        let speaker_name = speaker.name()?;
        check_speaker(&speaker_name)?;
        let mut matches = host
            .output_devices()?
            .filter(|d| d.name().is_ok_and(|n| n == CABLE));
        let cable = matches
            .next()
            .context("Both requires CABLE Input (VB-Audio Virtual Cable).")?;
        ensure!(
            matches.next().is_none(),
            "Multiple matching VB-CABLE playback devices."
        );
        let input = cable.default_output_config()?;
        let output = speaker.default_output_config()?;
        check_format(&input, "VB-CABLE")?;
        check_format(&output, "the speakers")?;

        // The laptop and phone get identical quantized data and targets.
        // Reserve more local slots than the 100 ms playout delay. A stalled
        // network never blocks the physical playback callback.
        let (local_tx, local_rx) = sync_channel(32);
        let (network_tx, blocks) = sync_channel(12);
        let health = Arc::new(Health {
            failed: AtomicBool::new(false),
            last_playback: AtomicU64::new(elapsed_ms(origin) as u64),
        });
        let active = health.clone();
        let fault = health.clone();
        let mut player = Player::new(local_rx);
        let channels = output.channels() as usize;
        let rate = output.sample_rate().0;
        let out = speaker
            .build_output_stream_raw(
                &output.config(),
                output.sample_format(),
                move |data, info| {
                    let now = elapsed_ms(origin);
                    active.last_playback.store(now as u64, Ordering::Relaxed);
                    if active.failed.load(Ordering::Acquire) {
                        data.bytes_mut().fill(0);
                        return;
                    }
                    let ts = info.timestamp();
                    let lead = ts
                        .playback
                        .duration_since(&ts.callback)
                        .map_or(0.0, |delay| delay.as_secs_f64() * 1000.0);
                    let at = now + lead;
                    match data.sample_format() {
                        SampleFormat::F32 => {
                            player.render(data.as_slice_mut::<f32>().unwrap(), channels, rate, at)
                        }
                        SampleFormat::I16 => {
                            player.render(data.as_slice_mut::<i16>().unwrap(), channels, rate, at)
                        }
                        SampleFormat::I32 => {
                            player.render(data.as_slice_mut::<i32>().unwrap(), channels, rate, at)
                        }
                        _ => {
                            data.bytes_mut().fill(0);
                            active.failed.store(true, Ordering::Release);
                        }
                    }
                },
                move |_| fault.failed.store(true, Ordering::Release),
                None,
            )
            .context("Could not open the original speakers for synchronized playback")?;
        let active = health.clone();
        let fault = health.clone();
        let mut packer = Packer::new();
        let rate = input.sample_rate().0;
        let channels = input.channels() as usize;
        // CPAL's WASAPI backend enables loopback on an eRender endpoint.
        // Never call default_input_device or reopen on a different endpoint.
        let capture = cable
            .build_input_stream_raw(
                &input.config(),
                input.sample_format(),
                move |data, info| {
                    if active.failed.load(Ordering::Acquire) {
                        return;
                    }
                    let now = elapsed_ms(origin);
                    let ts = info.timestamp();
                    let age = ts.callback.duration_since(&ts.capture).map_or_else(
                        || (data.len() / channels) as f64 * 1000.0 / f64::from(rate),
                        |age| age.as_secs_f64() * 1000.0,
                    );
                    if age > LEAD_MS {
                        return;
                    }
                    let emit = |block: Block| {
                        // The opt-in hardware smoke test renders only zeroes.
                        // If a different app begins using the cable, fail
                        // before even queueing that audio for either sink.
                        #[cfg(test)]
                        if block.samples.iter().any(|pair| *pair != [0; 2]) {
                            active.failed.store(true, Ordering::Release);
                            return;
                        }
                        if block.target > now && local_tx.try_send(block).is_ok() {
                            let _ = network_tx.try_send(block);
                        }
                    };
                    let at = now - age;
                    match data.sample_format() {
                        SampleFormat::F32 => {
                            packer.push(data.as_slice::<f32>().unwrap(), channels, rate, at, emit)
                        }
                        SampleFormat::I16 => {
                            packer.push(data.as_slice::<i16>().unwrap(), channels, rate, at, emit)
                        }
                        SampleFormat::I32 => {
                            packer.push(data.as_slice::<i32>().unwrap(), channels, rate, at, emit)
                        }
                        _ => active.failed.store(true, Ordering::Release),
                    }
                },
                move |_| fault.failed.store(true, Ordering::Release),
                None,
            )
            .context("Could not loop back VB-CABLE playback")?;
        ensure!(
            speaker.name()? == speaker_name && cable.name()? == CABLE,
            "Windows playback devices changed during setup"
        );
        Ok(Self {
            origin,
            generation,
            speaker: speaker_name,
            cable: CABLE.into(),
            source: Source::Live(Devices {
                input: capture,
                output: out,
                health,
                blocks,
            }),
        })
    }

    pub fn play(&self) -> Result<()> {
        if let Source::Live(devices) = &self.source {
            // Opening a cold endpoint can take seconds. Only start the
            // watchdog once Windows has finished initializing both devices.
            devices
                .health
                .last_playback
                .store(elapsed_ms(self.origin) as u64, Ordering::Relaxed);
            devices.output.play()?;
            devices.input.play()?;
        }
        Ok(())
    }

    pub fn speaker_name(&self) -> &str {
        &self.speaker
    }
    pub fn cable_name(&self) -> &str {
        &self.cable
    }

    pub fn try_block(&mut self) -> Result<Option<Vec<u8>>> {
        let now = elapsed_ms(self.origin);
        match &mut self.source {
            Source::Lab { next } => {
                if now < *next {
                    return Ok(None);
                }
                if now - *next > 3.0 * BLOCK_MS {
                    *next = now;
                }
                let mut block = Block::empty(*next + LEAD_MS);
                for (i, pair) in block.samples.iter_mut().enumerate() {
                    let tone = (std::f32::consts::TAU * i as f32 / 120.0).sin();
                    *pair = [quantize(tone * 0.01); 2];
                }
                *next += BLOCK_MS;
                Ok(Some(block.packet(self.generation)))
            }
            Source::Live(devices) => {
                let health = &devices.health;
                ensure!(
                    !health.failed.load(Ordering::Acquire),
                    "Windows audio device changed or stopped. Re-enable Both."
                );
                ensure!(
                    (now as u64).saturating_sub(health.last_playback.load(Ordering::Relaxed))
                        < 2000,
                    "Speaker playback timed out. Re-enable Both."
                );
                loop {
                    match devices.blocks.try_recv() {
                        Ok(block) if block.target > now + 10.0 => {
                            return Ok(Some(block.packet(self.generation)))
                        }
                        Ok(_) => continue,
                        Err(TryRecvError::Empty) => return Ok(None),
                        Err(TryRecvError::Disconnected) => bail!("VB-CABLE playback stopped."),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Read-only preflight. CPAL's default_output_device checks eConsole only.
    // Also skip the test if media or communications use this endpoint, or if
    // another application is already sending audio to it explicitly.
    fn cable_is_idle() -> Result<bool> {
        use windows::{
            core::BSTR,
            Win32::{
                Devices::Properties::DEVPKEY_Device_FriendlyName,
                Media::Audio::{
                    eCommunications, eConsole, eMultimedia, eRender, AudioSessionStateActive,
                    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
                    DEVICE_STATE_ACTIVE,
                },
                System::Com::{
                    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL,
                    COINIT_MULTITHREADED, STGM_READ,
                },
            },
        };
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() }
            }
        }
        fn is_cable(device: &IMMDevice) -> Result<bool> {
            let store = unsafe { device.OpenPropertyStore(STGM_READ)? };
            let name =
                unsafe { store.GetValue(std::ptr::from_ref(&DEVPKEY_Device_FriendlyName).cast())? };
            Ok(BSTR::try_from(&name)? == CABLE)
        }
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let _apartment = Apartment;
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            for role in [eConsole, eMultimedia, eCommunications] {
                if is_cable(&devices.GetDefaultAudioEndpoint(eRender, role)?)? {
                    return Ok(false);
                }
            }
            let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            for index in 0..outputs.GetCount()? {
                let device = outputs.Item(index)?;
                if !is_cable(&device)? {
                    continue;
                }
                let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
                let sessions = manager.GetSessionEnumerator()?;
                for i in 0..sessions.GetCount()? {
                    if sessions.GetSession(i)?.GetState()? == AudioSessionStateActive {
                        return Ok(false);
                    }
                }
                return Ok(true);
            }
        }
        bail!("Hardware smoke test requires the exact VB-CABLE playback endpoint.")
    }

    #[test]
    #[ignore = "Requires an idle, non-default VB-CABLE render endpoint and physical speakers"]
    fn hardware_silent_cable_timing() -> Result<()> {
        use std::{thread, time::Duration};
        if !cable_is_idle()? {
            eprintln!("Skipped because VB-CABLE is a default or has an active session.");
            return Ok(());
        }
        let cable = cpal::default_host()
            .output_devices()?
            .find(|device| device.name().is_ok_and(|name| name == CABLE))
            .context("No VB-CABLE render endpoint")?;
        let format = cable.default_output_config()?;
        check_format(&format, "VB-CABLE")?;
        let failed = Arc::new(AtomicBool::new(false));
        let fault = failed.clone();
        let silence = cable.build_output_stream_raw(
            &format.config(),
            format.sample_format(),
            |data, _| data.bytes_mut().fill(0),
            move |_| fault.store(true, Ordering::Release),
            None,
        )?;
        let origin = Instant::now();
        let generation = 0x7834_9201;
        let mut mirror = thread::spawn(move || Mirror::prepare(origin, generation, false))
            .join()
            .expect("device setup thread")?;
        mirror.play()?;
        silence.play()?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut leads = Vec::with_capacity(100);
        let mut last = None::<f64>;
        let mut contiguous = 0;
        while leads.len() < 100 && Instant::now() < deadline {
            ensure!(!failed.load(Ordering::Acquire), "Silent render failed");
            let Some(packet) = mirror.try_block()? else {
                thread::sleep(Duration::from_millis(1));
                continue;
            };
            let received = elapsed_ms(origin);
            ensure!(
                packet.len() == 12 + 240 * 2 * 2,
                "Unexpected stereo PCM length"
            );
            ensure!(
                packet[..4] == generation.to_le_bytes(),
                "Generation mismatch"
            );
            ensure!(
                packet[12..].iter().all(|&byte| byte == 0),
                "Cable was not silent"
            );
            let target = f64::from_le_bytes(packet[4..12].try_into()?);
            ensure!(target.is_finite(), "Invalid playout target");
            if let Some(previous) = last {
                ensure!(target > previous, "Playout clock moved backwards");
                if (target - previous - BLOCK_MS).abs() < 0.01 {
                    contiguous += 1;
                }
            }
            last = Some(target);
            leads.push(target - received);
        }
        drop(silence);
        drop(mirror);
        ensure!(
            leads.len() == 100,
            "Only {} timed blocks received",
            leads.len()
        );
        leads.sort_by(f64::total_cmp);
        eprintln!(
            "100 silent stereo blocks, {contiguous}/99 adjacent. Lead in ms min {:.1}, p10 {:.1}, median {:.1}, max {:.1}",
            leads[0], leads[10], leads[50], leads[99]
        );
        ensure!(contiguous >= 90, "Too many gaps in the 5 ms cadence");
        ensure!(
            leads[10] >= 40.0 && (65.0..=115.0).contains(&leads[50]),
            "Insufficient or implausible playout lead"
        );
        Ok(())
    }

    #[test]
    fn lab_needs_no_device_and_encodes_exact_wire_format() {
        let origin = Instant::now();
        let mut lab = Mirror::prepare(origin, 0x78563412, true).unwrap();
        assert_eq!(lab.cable_name(), "Synthetic cable");
        assert_eq!(lab.speaker_name(), "Synthetic speaker");
        let packet = lab.try_block().unwrap().unwrap();
        assert_eq!(packet.len(), 972);
        assert_eq!(&packet[0..4], &[0x12, 0x34, 0x56, 0x78]);
        let target = f64::from_le_bytes(packet[4..12].try_into().unwrap());
        assert!((LEAD_MS..=elapsed_ms(origin) + LEAD_MS).contains(&target));
        assert!(packet[12..].iter().any(|s| *s != 0));
        assert!(packet[12..]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[..2] == p[2..]));
    }

    #[test]
    fn packer_preserves_stereo_order_across_split_callbacks() {
        let raw = [0.25_f32, -0.5].repeat(480);
        let mut packer = Packer::new();
        let mut packets = vec![];
        packer.push(&raw[..192], 2, 48_000, 300.0, |b| packets.push(b));
        packer.push(&raw[192..], 2, 48_000, 302.0, |b| packets.push(b));
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].target, 400.0);
        assert!((packets[1].target - 405.0).abs() < 1e-6);
        assert_eq!(&packets[0].packet(3)[12..16], &[0, 0x20, 0, 0xc0]);
        assert_eq!(packets[1].samples[239], [8192, -16384]);
    }

    #[test]
    fn one_second_of_44100_mono_becomes_two_hundred_stereo_blocks() {
        let mut packer = Packer::new();
        let mut count = 0;
        let mut emit = |b: Block| {
            assert!((b.target - (100.0 + count as f64 * 5.0)).abs() < 1e-5);
            assert!(b.samples.iter().all(|s| *s == [4096; 2]));
            count += 1;
        };
        for n in 0..100 {
            packer.push(&[4096_i16; 441], 1, 44_100, f64::from(n) * 10.0, &mut emit);
        }
        // One more sample supplies the right endpoint of the final interpolation.
        packer.push(&[4096_i16], 1, 44_100, 1000.0, &mut emit);
        assert_eq!(count, 200);
    }

    #[test]
    fn player_honors_first_sample_deadline_and_discards_expired_blocks() {
        let (tx, rx) = sync_channel(4);
        for (target, sample) in [(50.0, -16384), (100.0, 16384), (105.0 + 1e-9, 8192)] {
            let mut block = Block::empty(target);
            block.samples.fill([sample; 2]);
            tx.try_send(block).unwrap();
        }
        let mut player = Player::new(rx);
        let mut raw = [1.0_f32; 960];
        player.render(&mut raw, 1, 48_000, 95.0);
        assert!(raw[..240].iter().all(|s| *s == 0.0));
        assert!(raw[240..480].iter().all(|s| (*s - 0.5).abs() < 1e-5));
        assert!(raw[480..720].iter().all(|s| (*s - 0.25).abs() < 1e-5));
        assert!(raw[720..].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn clocks_slew_for_drift_and_rebase_after_silence() {
        let mut clock = Clock::default();
        for i in 0..1000 {
            let measured = f64::from(i) * 10.002;
            let (start, step, reset) = clock.buffer(measured, 480, 48_000);
            assert_eq!(reset, i == 0);
            assert!((start - measured).abs() < 0.11);
            assert!((step / FRAME_MS - 1.0).abs() <= 0.00151);
        }
        let mut packer = Packer::new();
        packer.push(&[1.0_f32; 120], 1, 48_000, 0.0, |_| panic!("partial block"));
        let mut result = None;
        packer.push(&[0.0_f32; 240], 1, 48_000, 2000.0, |b| result = Some(b));
        let fresh = result.unwrap();
        assert_eq!(fresh.target, 2100.0);
        assert!(fresh.samples.iter().all(|s| *s == [0; 2]));
    }

    #[test]
    fn never_render_back_into_the_cable() {
        assert!(check_speaker(CABLE).is_err());
        assert!(check_speaker("CABLE In 16ch (VB-Audio Virtual Cable)").is_err());
        assert!(check_speaker("Speakers (Realtek(R) Audio)").is_ok());
        assert_eq!(quantize(f32::NAN), 0);
        assert_eq!(quantize(1.1), i16::MAX);
        assert_eq!(quantize(-1.0), i16::MIN);
    }
}
