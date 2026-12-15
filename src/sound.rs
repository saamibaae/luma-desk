//! Explicitly enabled, memory-only sound. CPAL uses WASAPI loopback when
//! building an input stream on a Windows render device.
use anyhow::{bail, ensure, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    SampleFormat,
};
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{sync_channel, Receiver, RecvTimeoutError, TryRecvError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub const FRAME_MS: u64 = 10;
const BITRATE: u64 = 96_000;
const PACKET_BYTES: usize = (BITRATE * FRAME_MS / 8000) as usize;
const MAX_AGE: Duration = Duration::from_millis(3 * FRAME_MS);

#[derive(Debug, PartialEq)]
pub struct Packet {
    pub index: u64,
    pub captured: Instant,
    pub bytes: Vec<u8>,
}

pub struct Audio {
    stream: Option<cpal::Stream>,
    encoder: Child,
    packets: Receiver<Packet>,
    faults: Receiver<String>,
    stopping: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Audio {
    pub fn start(ffmpeg: &Path) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("No active Windows playback device")?;
        let config = device.default_output_config()?;
        // Never block a Windows audio callback on the encoder or the phone.
        let (pcm_tx, pcm) = sync_channel(3);
        let (fault_tx, faults) = sync_channel(1);
        let stream = device.build_input_stream_raw(
            &config.config(),
            config.sample_format(),
            move |data, _| {
                let _ = pcm_tx.try_send((Instant::now(), data.bytes().to_vec()));
            },
            move |e| {
                let _ = fault_tx.try_send(e.to_string());
            },
            None,
        )?;
        Self::encode(
            ffmpeg,
            config.sample_format(),
            config.sample_rate().0,
            config.channels(),
            Some(stream),
            move |_| pcm.recv().ok(),
            faults,
        )
    }

    /// The tab source supplies whole blocks of stereo 48 kHz float PCM.
    /// Its sender may outlive the encoder, including while a tab is silent.
    pub fn from_tab(ffmpeg: &Path, pcm: Receiver<Vec<u8>>) -> Result<Self> {
        let (_, faults) = sync_channel(1);
        Self::encode(
            ffmpeg,
            SampleFormat::F32,
            48_000,
            2,
            None,
            move |stop| tab_block(&pcm, stop),
            faults,
        )
    }

    /// The loopback-only lab supplies a quiet 500 Hz tone, without opening a
    /// Windows audio device. Five whole cycles keep consecutive blocks seamless.
    #[cfg(feature = "lab")]
    pub fn synthetic(ffmpeg: &Path) -> Result<Self> {
        let block: Vec<u8> = (0..480)
            .flat_map(|i| {
                let sample = 0.01 * (std::f32::consts::TAU * i as f32 / 96.0).sin();
                [sample, sample]
            })
            .flat_map(f32::to_le_bytes)
            .collect();
        let mut next = Instant::now();
        let pcm = move |_: &AtomicBool| {
            let wait = next.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                thread::sleep(wait);
            }
            let now = Instant::now();
            // Do not burst old tone blocks after a scheduler or pipe stall.
            let period = Duration::from_millis(FRAME_MS);
            next = if now > next + period {
                now + period
            } else {
                next + period
            };
            Some((now, block.clone()))
        };
        let (_, faults) = sync_channel(1);
        Self::encode(ffmpeg, SampleFormat::F32, 48_000, 2, None, pcm, faults)
    }

    fn encode(
        ffmpeg: &Path,
        format: SampleFormat,
        rate: u32,
        channels: u16,
        stream: Option<cpal::Stream>,
        mut pcm: impl FnMut(&AtomicBool) -> Option<(Instant, Vec<u8>)> + Send + 'static,
        faults: Receiver<String>,
    ) -> Result<Self> {
        let (header, block) = wave_format(format, rate, channels)?;
        let (tx, packets) = sync_channel(3);

        // Ogg holds one full packet for the next page, even with page_duration=1.
        // Hard CBR gives exact packet boundaries on a raw data pipe.
        let mut command = Command::new(ffmpeg);
        command.args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-probesize",
            "32",
            "-analyzeduration",
            "1",
            "-f",
            "wav",
            "-ignore_length",
            "1",
            "-max_size",
            &block.to_string(),
            "-i",
            "pipe:0",
            "-map",
            "0:a:0",
            "-ac",
            "2",
            "-ar",
            "48000",
        ]);
        if rate != 48_000 {
            // Resampling retains a few samples for the filter. Pad just once
            // so a full first packet needn't wait for another 10 ms block.
            let pad = if rate < 24_000 { "120S" } else { "48S" };
            command.args(["-af", &format!("aresample=48000,adelay={pad}:all=1")]);
        }
        let encoder = command
            .args([
                "-c:a",
                "libopus",
                "-application",
                "lowdelay",
                "-frame_duration",
                &FRAME_MS.to_string(),
                "-b:a",
                &BITRATE.to_string(),
                "-vbr",
                "off",
                "-flush_packets",
                "1",
                "-f",
                "data",
                "pipe:1",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Could not launch the Opus encoder")?;

        let stopping = Arc::new(AtomicBool::new(false));
        let mut audio = Self {
            stream,
            encoder,
            packets,
            faults,
            stopping: stopping.clone(),
            threads: vec![],
        };
        let mut input = audio
            .encoder
            .stdin
            .take()
            .context("Audio input pipe unavailable")?;
        input.write_all(&header)?;
        let mut output = audio
            .encoder
            .stdout
            .take()
            .context("Audio output pipe unavailable")?;

        // Track capture time through both pipes. Only timestamps are queued
        // here. The media channels each hold at most three items.
        let (clock_tx, clock) = sync_channel(128);
        audio
            .threads
            .push(
                thread::Builder::new()
                    .name("loopback-pcm".into())
                    .spawn(move || {
                        let mut converted = Vec::new();
                        let mut timing = BlockClock::new(rate, channels);
                        while !stopping.load(Ordering::Acquire) {
                            let Some((captured, chunk)) = pcm(&stopping) else {
                                break;
                            };
                            if captured.elapsed() > MAX_AGE {
                                continue;
                            }
                            let data = float_pcm(format, &chunk, &mut converted);
                            for _ in 0..timing.count(data.len()) {
                                if clock_tx.try_send(captured).is_err() {
                                    return;
                                }
                            }
                            if input.write_all(data).is_err() {
                                return;
                            }
                        }
                    })?,
            );
        audio
            .threads
            .push(
                thread::Builder::new()
                    .name("loopback-opus".into())
                    .spawn(move || {
                        for index in 0.. {
                            let Ok(bytes) = read_packet(&mut output) else {
                                break;
                            };
                            let Ok(captured) = clock.recv() else { break };
                            // Index every encoded packet, including any skipped under
                            // backpressure, so the RTP clock can preserve the gap.
                            if captured.elapsed() <= MAX_AGE {
                                let _ = tx.try_send(Packet {
                                    index,
                                    captured,
                                    bytes,
                                });
                            }
                        }
                    })?,
            );
        if let Some(stream) = &audio.stream {
            stream.play()?;
        }
        Ok(audio)
    }

    /// One raw 480-sample stereo Opus payload, indexed from zero.
    pub fn try_frame(&mut self) -> Result<Option<Packet>> {
        if let Ok(reason) = self.faults.try_recv() {
            bail!("Audio device changed or disconnected. Re-enable sound. {reason}")
        }
        next_packet(&self.packets, Instant::now())
    }
}

fn tab_block(pcm: &Receiver<Vec<u8>>, stopping: &AtomicBool) -> Option<(Instant, Vec<u8>)> {
    while !stopping.load(Ordering::Acquire) {
        match pcm.recv_timeout(Duration::from_millis(FRAME_MS)) {
            Ok(block) if block.len() == 480 * 2 * 4 => return Some((Instant::now(), block)),
            Ok(_) | Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => continue,
        }
    }
    None
}

fn next_packet(packets: &Receiver<Packet>, now: Instant) -> Result<Option<Packet>> {
    loop {
        match packets.try_recv() {
            Ok(p) if now.saturating_duration_since(p.captured) <= MAX_AGE => {
                return Ok(Some(p));
            }
            Ok(_) => continue,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => {
                bail!("Opus stream ended. Check FFmpeg libopus support.")
            }
        }
    }
}

// Windows callback lengths can differ from an Opus packet. Count whole
// packets across callback boundaries without rounding 22.05 kHz, for example.
struct BlockClock {
    scaled_bytes: u64,
    per_packet: u64,
}
impl BlockClock {
    fn new(rate: u32, channels: u16) -> Self {
        Self {
            scaled_bytes: 0,
            per_packet: u64::from(rate) * u64::from(channels) * 4 * FRAME_MS,
        }
    }

    fn count(&mut self, bytes: usize) -> u64 {
        self.scaled_bytes += bytes as u64 * 1000;
        let count = self.scaled_bytes / self.per_packet;
        self.scaled_bytes %= self.per_packet;
        count
    }
}

// With integer WAV formats FFmpeg probes for compressed audio hidden in PCM,
// buffering 64 KiB at startup. Normalize integers in the writer thread. The
// common WASAPI float format passes through without any extra copy.
fn float_pcm<'a>(format: SampleFormat, chunk: &'a [u8], scratch: &'a mut Vec<u8>) -> &'a [u8] {
    scratch.clear();
    match format {
        SampleFormat::I16 => {
            for value in chunk.as_chunks::<2>().0 {
                let sample = f32::from(i16::from_le_bytes([value[0], value[1]])) / 32768.0;
                scratch.extend_from_slice(&sample.to_le_bytes());
            }
        }
        SampleFormat::I32 => {
            for value in chunk.as_chunks::<4>().0 {
                let sample = i32::from_le_bytes([value[0], value[1], value[2], value[3]]) as f32
                    / 2147483648.0;
                scratch.extend_from_slice(&sample.to_le_bytes());
            }
        }
        _ => return chunk,
    }
    scratch
}

// A WAV header lets the demuxer read at most one 10 ms block at a time.
fn wave_format(format: SampleFormat, rate: u32, channels: u16) -> Result<(Vec<u8>, u32)> {
    ensure!(
        matches!(
            format,
            SampleFormat::F32 | SampleFormat::I16 | SampleFormat::I32
        ),
        "Unsupported Windows audio format"
    );
    ensure!(
        (1..=32).contains(&channels) && (8000..=768000).contains(&rate),
        "Unsupported Windows audio configuration"
    );
    let align = channels * 4;
    let mut data = Vec::with_capacity(44);
    data.extend(b"RIFF");
    data.extend(u32::MAX.to_le_bytes());
    data.extend(b"WAVEfmt ");
    data.extend(16_u32.to_le_bytes());
    data.extend(3_u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
    data.extend(channels.to_le_bytes());
    data.extend(rate.to_le_bytes());
    data.extend((rate * u32::from(align)).to_le_bytes());
    data.extend(align.to_le_bytes());
    data.extend(32_u16.to_le_bytes());
    data.extend(b"data");
    data.extend(u32::MAX.to_le_bytes());
    Ok((data, (rate * FRAME_MS as u32 / 1000) * u32::from(align)))
}

impl Drop for Audio {
    fn drop(&mut self) {
        // Closing capture drops the PCM sender. Killing the encoder also
        // unblocks both pipe ends, even if playback is currently silent.
        self.stopping.store(true, Ordering::Release);
        self.stream.take();
        let _ = self.encoder.kill();
        let _ = self.encoder.wait();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn read_packet(output: &mut impl Read) -> Result<Vec<u8>> {
    let mut bytes = vec![0; PACKET_BYTES];
    output.read_exact(&mut bytes)?;
    // libopus lowdelay emits one 10 ms CELT frame (configuration 18, 22,
    // 26 or 30), with mono or stereo signalled independently.
    let toc = bytes[0];
    ensure!(
        matches!(toc >> 3, 18 | 22 | 26 | 30) && toc & 3 == 0,
        "Unexpected Opus packet format"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_blocks_require_complete_pcm_and_can_stop_with_sender_alive() {
        let stop = AtomicBool::new(false);
        let (tx, rx) = sync_channel(2);
        tx.try_send(vec![0; 3840]).unwrap();
        tx.try_send(vec![0; 3839]).unwrap();
        assert_eq!(tab_block(&rx, &stop).unwrap().1.len(), 3840);
        assert!(tab_block(&rx, &stop).is_none());
        stop.store(true, Ordering::Release);
        assert!(tab_block(&rx, &stop).is_none());
        assert!(tx.try_send(vec![0; 3840]).is_ok());
    }

    #[test]
    fn wave_header_declares_float_and_ten_ms_blocks() {
        let (header, block) = wave_format(SampleFormat::F32, 48000, 2).unwrap();
        assert_eq!(header.len(), 44);
        assert_eq!(&header[20..24], &[3, 0, 2, 0]);
        assert_eq!(&header[32..36], &[8, 0, 32, 0]);
        assert_eq!(block, 3840);
        assert_eq!(wave_format(SampleFormat::I16, 44100, 1).unwrap().1, 1764);
        assert!(wave_format(SampleFormat::I16, 0, 1).is_err());
        assert!(wave_format(SampleFormat::U16, 48000, 1).is_err());
    }

    #[test]
    fn integer_pcm_is_normalized_before_encoding() {
        let mut scratch = vec![];
        let expected = [-1.0_f32, 0.5]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        let short = [i16::MIN, 16384]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        let long = [i32::MIN, 1 << 30]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(float_pcm(SampleFormat::I16, &short, &mut scratch), expected);
        assert_eq!(float_pcm(SampleFormat::I32, &long, &mut scratch), expected);
        assert_eq!(
            float_pcm(SampleFormat::F32, &expected, &mut scratch).as_ptr(),
            expected.as_ptr()
        );
    }

    #[test]
    fn clock_handles_split_and_batched_pcm_without_drift() {
        let mut timing = BlockClock::new(48_000, 2);
        assert_eq!(timing.count(100 * 8), 0);
        assert_eq!(timing.count(380 * 8), 1);
        assert_eq!(timing.count(960 * 8), 2);
        let mut timing = BlockClock::new(22_050, 1);
        assert_eq!((0..100).map(|_| timing.count(441 * 4)).sum::<u64>(), 200);
    }

    #[test]
    fn raw_cbr_preserves_packet_boundaries_and_rejects_wrong_duration() {
        assert_eq!(PACKET_BYTES, 120);
        let mut stream = [0xf4; 241];
        stream[120] = 0xd4;
        let mut source = stream.as_slice();
        assert_eq!(read_packet(&mut source).unwrap(), vec![0xf4; 120]);
        assert_eq!(read_packet(&mut source).unwrap()[0], 0xd4);
        assert!(read_packet(&mut source).is_err());
        assert!(read_packet(&mut [0xfc; 120].as_slice()).is_err());
    }

    #[test]
    fn stalled_receiver_skips_stale_audio_without_renumbering() {
        let (tx, rx) = sync_channel(3);
        let start = Instant::now();
        let now = start + MAX_AGE + Duration::from_millis(1);
        for (index, captured) in [start, start, now].into_iter().enumerate() {
            tx.try_send(Packet {
                index: index as u64,
                captured,
                bytes: vec![0xf4],
            })
            .unwrap();
        }
        assert_eq!(next_packet(&rx, now).unwrap().unwrap().index, 2);
        assert_eq!(next_packet(&rx, now).unwrap(), None);
        drop(tx);
        assert!(next_packet(&rx, now).is_err());
    }
}
