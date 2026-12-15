//! User-initiated Windows system audio, streamed in memory only. CPAL's WASAPI
//! backend opens loopback whenever the input stream is built on a render device.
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
    sync::mpsc::{sync_channel, Receiver, TryRecvError},
    thread::{self, JoinHandle},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub struct Audio {
    stream: Option<cpal::Stream>,
    encoder: Child,
    packets: Receiver<Vec<u8>>,
    faults: Receiver<String>,
    threads: Vec<JoinHandle<()>>,
}

impl Audio {
    pub fn start(ffmpeg: &Path) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("No active Windows playback device")?;
        let config = device.default_output_config()?;
        let (header, block) = wave_format(
            config.sample_format(),
            config.sample_rate().0,
            config.channels(),
        )?;

        // Never block a Windows audio callback on pipe writes or on the phone.
        let (pcm_tx, pcm) = sync_channel(5);
        let (fault_tx, faults) = sync_channel(1);
        let stream = device.build_input_stream_raw(
            &config.config(),
            config.sample_format(),
            move |data, _| {
                let _ = pcm_tx.try_send(data.bytes().to_vec());
            },
            move |e| {
                let _ = fault_tx.try_send(e.to_string());
            },
            None,
        )?;

        let (tx, packets) = sync_channel(4);
        let encoder = Command::new(ffmpeg)
            .args([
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
                "-ac",
                "2",
                "-ar",
                "48000",
                "-c:a",
                "libopus",
                "-application",
                "lowdelay",
                "-frame_duration",
                "20",
                "-b:a",
                "96k",
                "-page_duration",
                "20000",
                "-flush_packets",
                "1",
                "-f",
                "opus",
                "pipe:1",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Could not launch the Opus encoder")?;

        let mut audio = Self {
            stream: Some(stream),
            encoder,
            packets,
            faults,
            threads: vec![],
        };
        let mut input = audio
            .encoder
            .stdin
            .take()
            .context("Audio input pipe unavailable")?;
        input.write_all(&header)?;
        let output = audio
            .encoder
            .stdout
            .take()
            .context("Audio output pipe unavailable")?;
        audio
            .threads
            .push(
                thread::Builder::new()
                    .name("loopback-pcm".into())
                    .spawn(move || {
                        for chunk in pcm {
                            if input.write_all(&chunk).is_err() {
                                break;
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
                        let _ = read_opus(output, |packet| {
                            let _ = tx.try_send(packet);
                        });
                    })?,
            );
        audio.stream.as_ref().unwrap().play()?;
        Ok(audio)
    }

    /// One raw stereo Opus payload at a time. Each represents 960 samples at 48 kHz.
    pub fn try_frame(&mut self) -> Result<Option<Vec<u8>>> {
        if let Ok(reason) = self.faults.try_recv() {
            bail!("Audio device changed or disconnected. Re-enable sound. {reason}")
        }
        match self.packets.try_recv() {
            Ok(packet) => Ok(Some(packet)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                bail!("Opus stream ended. Check FFmpeg libopus support.")
            }
        }
    }
}

// Give the unbounded pipe a WAV header so FFmpeg accepts a 10 ms read limit.
// Its raw PCM demuxer otherwise batches about four Opus frames per read.
fn wave_format(format: SampleFormat, rate: u32, channels: u16) -> Result<(Vec<u8>, u32)> {
    let (tag, bits): (u16, u16) = match format {
        SampleFormat::F32 => (3, 32), // WAVE_FORMAT_IEEE_FLOAT
        SampleFormat::I16 => (1, 16),
        SampleFormat::I32 => (1, 32),
        _ => bail!("Unsupported Windows audio format"),
    };
    ensure!(
        (1..=32).contains(&channels) && (8000..=768000).contains(&rate),
        "Unsupported Windows audio configuration"
    );
    let align = channels * (bits / 8);
    let mut data = Vec::with_capacity(44);
    data.extend(b"RIFF");
    data.extend(u32::MAX.to_le_bytes());
    data.extend(b"WAVEfmt ");
    data.extend(16_u32.to_le_bytes());
    data.extend(tag.to_le_bytes());
    data.extend(channels.to_le_bytes());
    data.extend(rate.to_le_bytes());
    data.extend((rate * u32::from(align)).to_le_bytes());
    data.extend(align.to_le_bytes());
    data.extend(bits.to_le_bytes());
    data.extend(b"data");
    data.extend(u32::MAX.to_le_bytes());
    Ok((data, (rate / 100) * u32::from(align)))
}

impl Drop for Audio {
    fn drop(&mut self) {
        // Closing capture drops the PCM sender. Killing the encoder also
        // unblocks both pipe ends, even if playback is currently silent.
        self.stream.take();
        let _ = self.encoder.kill();
        let _ = self.encoder.wait();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

// FFmpeg writes Ogg with one logical stream. Its page boundaries need not
// match Opus packets. A lace of 255 continues the packet onto the next lace.
fn read_opus(mut output: impl Read, mut emit: impl FnMut(Vec<u8>)) -> Result<()> {
    let mut packet = Vec::new();
    let mut headers = 0;
    let mut page = [0u8; 27];
    let mut segments = [0u8; 255];
    loop {
        output.read_exact(&mut page)?;
        ensure!(&page[..5] == b"OggS\0", "Unexpected audio stream");
        let laces = &mut segments[..page[26] as usize];
        output.read_exact(laces)?;
        for &n in laces.iter() {
            let start = packet.len();
            ensure!(start + n as usize <= 65_535, "Oversized Ogg packet");
            packet.resize(start + n as usize, 0);
            output.read_exact(&mut packet[start..])?;
            if n == 255 {
                continue;
            }
            if headers < 2 {
                let prefix = [b"OpusHead", b"OpusTags"][headers];
                ensure!(packet.starts_with(prefix), "Invalid Opus headers");
                headers += 1;
                packet.clear();
            } else if !packet.is_empty() {
                emit(std::mem::take(&mut packet));
            }
        }
        if page[5] & 4 != 0 {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_header_declares_stream_format_and_ten_ms_blocks() {
        let (header, block) = wave_format(SampleFormat::F32, 48000, 2).unwrap();
        assert_eq!(header.len(), 44);
        assert_eq!(&header[20..24], &[3, 0, 2, 0]);
        assert_eq!(&header[32..36], &[8, 0, 32, 0]);
        assert_eq!(block, 3840);
        assert_eq!(wave_format(SampleFormat::I16, 44100, 1).unwrap().1, 882);
        assert!(wave_format(SampleFormat::I16, 0, 1).is_err());
    }

    #[test]
    fn splits_ogg_and_skips_headers() {
        fn page(flags: u8, segments: &[u8], data: &[u8]) -> Vec<u8> {
            let mut bytes = vec![0; 27];
            bytes[..4].copy_from_slice(b"OggS");
            bytes[5] = flags;
            bytes[26] = segments.len() as u8;
            bytes.extend(segments);
            bytes.extend(data);
            bytes
        }
        let mut bytes = page(2, &[8, 8], b"OpusHeadOpusTags");
        bytes.extend(page(0, &[255], &[7; 255]));
        bytes.extend(page(5, &[2, 1], &[7, 7, 42]));
        let mut packets = vec![];
        read_opus(bytes.as_slice(), |p| packets.push(p)).unwrap();
        assert_eq!(packets, [vec![7; 257], vec![42]]);
    }
}
