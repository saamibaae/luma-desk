//! Local desktop capture. Each Video owns one FFmpeg child and its two pipes.
//! Start a replacement on the setup thread before swapping bitrate or resolution.
//! The first access unit is independently decodable, even across a swap.
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Read},
    num::NonZeroUsize,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex, TryLockError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const STARTUP: Duration = Duration::from_secs(4);
const MAX_AU: usize = 4 * 1024 * 1024;
const QUEUE_SIZE: usize = 3;

/// Encoder fallback may change the hardware, never the capture target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Desktop,
    Window(NonZeroUsize),
    Synthetic,
}

#[derive(Clone, Copy, Debug)]
struct Format {
    width: u32,
    height: u32,
    mbps: u32,
    hevc: bool,
    level: &'static str,
}

impl Format {
    fn new(width: u32, height: u32, mbps: u32, codec: &str) -> Result<Self> {
        ensure!(matches!(codec, "h264" | "hevc"), "Unsupported video codec");
        ensure!(
            (64..=2880).contains(&width)
                && (64..=1800).contains(&height)
                && width.is_multiple_of(2)
                && height.is_multiple_of(2)
                && mbps > 0,
            "Invalid capture dimensions or bitrate"
        );
        let hevc = codec == "hevc";
        // At 60 fps, AVC is limited by macroblocks/sec, HEVC by luma samples/sec.
        // Cap the rate to the advertised constrained baseline / main-tier level.
        let (level, cap) = if hevc {
            match width * height * 60 {
                0..=33_177_600 => ("3.1", 10),
                33_177_601..=66_846_720 => ("4.0", 12),
                66_846_721..=133_693_440 => ("4.1", 20),
                133_693_441..=267_386_880 => ("5.0", 25),
                _ => ("5.1", 40),
            }
        } else {
            match width.div_ceil(16) * height.div_ceil(16) * 60 {
                0..=108_000 => ("3.1", 14),
                108_001..=216_000 => ("3.2", 20),
                216_001..=245_760 => ("4.0", 20),
                245_761..=522_240 => ("4.2", 50),
                522_241..=589_824 => ("5.0", 135),
                589_825..=983_040 => ("5.1", 240),
                _ => ("5.2", 240),
            }
        };
        Ok(Self {
            width,
            height,
            mbps: mbps.min(cap),
            hevc,
            level,
        })
    }

    fn encoders(self) -> &'static [&'static str] {
        if self.hevc {
            &["hevc_amf", "hevc_nvenc", "hevc_qsv"]
        } else {
            &["h264_amf", "h264_nvenc", "h264_qsv", "libx264"]
        }
    }

    fn command(self, ffmpeg: &Path, encoder: &str, source: Source) -> Command {
        let Self {
            width,
            height,
            mbps,
            hevc,
            level,
        } = self;
        let mut cmd = Command::new(ffmpeg);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd.env_remove("FFREPORT")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-nostats"]);

        let input = match source {
            Source::Synthetic => format!("testsrc2=size={width}x{height}:rate=60"),
            // Fixed canvas and centered aspect fit even if the window is resized.
            // Keep the local capture indicator visible. Never match by title.
            Source::Window(hwnd) => format!(
                "gfxcapture=hwnd={hwnd}:capture_border=1:display_border=1:width={width}:height={height}:resize_mode=scale_aspect:max_framerate=60:dup_frames=1:output_fmt=bgra"
            ),
            // Idle pictures still advance the IDR interval and stall watchdog.
            // Suppress padding at the encoder, never discard reference frames.
            Source::Desktop => "ddagrab=output_idx=0:framerate=60:draw_mouse=1:dup_frames=1".to_owned(),
        };
        cmd.args(["-f", "lavfi", "-i", &input]);

        let amd = encoder.ends_with("_amf");
        let intel = encoder.ends_with("_qsv");
        let filter = if source == Source::Synthetic {
            // Pacing at the encoder input avoids FFmpeg's initial -re burst.
            "format=nv12,realtime=limit=0.030".to_owned()
        } else if amd {
            // Keep the capture and scaled frame on the Radeon display adapter.
            format!("vpp_amf=w={width}:h={height}:format=nv12")
        } else {
            // NVENC/QSV can run on a different adapter from the display.
            // Feed NV12 in system memory instead of sharing adapter-bound surfaces.
            format!("hwdownload,format=bgra,scale={width}:{height}:flags=fast_bilinear,format=nv12")
        };
        cmd.args(["-vf", &format!("{filter},settb=1/60,setpts=N")])
            .args([
                "-map",
                "0:v:0",
                "-an",
                "-fps_mode",
                "passthrough",
                "-c:v",
                encoder,
            ]);
        if amd {
            cmd.args([
                "-usage",
                "ultralowlatency",
                "-latency",
                "1",
                "-quality",
                "speed",
                "-rc",
                "cbr",
                "-filler_data",
                "0",
                "-async_depth",
                "1",
                "-preanalysis",
                "0",
                "-aud",
                "1",
                "-forced_idr",
                "1",
            ]);
            if hevc {
                cmd.args(["-header_insertion_mode", "idr"]);
            } else {
                cmd.args(["-header_spacing", "30"]);
            }
        } else if encoder.ends_with("_nvenc") {
            // NVENC's low-latency CBR can emit a full-rate stream of filler
            // NALs on an unchanged desktop. Keep the same VBV and peak rate.
            cmd.args([
                "-preset",
                "p1",
                "-tune",
                "ull",
                "-rc",
                "vbr",
                "-rc-lookahead",
                "0",
                "-zerolatency",
                "1",
                "-delay",
                "0",
                "-aud",
                "1",
                "-forced-idr",
                "1",
            ]);
        } else if intel {
            cmd.args([
                "-preset",
                "veryfast",
                "-async_depth",
                "1",
                "-aud",
                "1",
                "-forced_idr",
                "1",
                "-idr_interval",
                "0",
            ]);
            if hevc {
                cmd.args(["-gpb", "0", "-tier", "main"]);
            } else {
                cmd.args(["-look_ahead", "0", "-repeat_pps", "1"]);
            }
        } else {
            cmd.args([
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-x264-params",
                "repeat-headers=1:aud=1:scenecut=0",
            ]);
        }
        let profile = if hevc {
            "main"
        } else if amd {
            "constrained_baseline"
        } else {
            "baseline"
        };
        let rate = format!("{mbps}M");
        // Quick Sync uses integer Media SDK levels and selects VBR when
        // the target is below the peak. Avoid encoding filler on static frames.
        let (level, target) = if intel {
            (level.replace('.', ""), format!("{}k", mbps * 950))
        } else {
            (level.to_owned(), rate.clone())
        };
        cmd.args([
            "-profile:v",
            profile,
            "-level:v",
            &level,
            "-bf",
            "0",
            "-g",
            "30",
        ])
        .args(["-force_key_frames", "expr:gte(n,n_forced*30)"])
        .args([
            "-b:v",
            &target,
            "-maxrate",
            &rate,
            "-bufsize",
            &(mbps * 1_000_000 / 30).to_string(),
        ]);

        // Each packet gets a short size record, then the complete Annex B AU.
        // tee writes its two slaves in order, with FIFO disabled and flush on
        // every packet. This avoids waiting for the next AUD (one frame later).
        let stream = if hevc { "hevc" } else { "h264" };
        cmd.args(["-f", "tee", "-use_fifo", "0"]).arg(format!(
            "[f=framecrc:flush_packets=1]pipe:1|[f={stream}:flush_packets=1]pipe:1"
        ));
        cmd
    }
}

fn read_au(input: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut line = String::new();
    loop {
        line.clear();
        input.take(4096).read_line(&mut line)?;
        ensure!(
            line.ends_with('\n'),
            "FFmpeg did not provide a complete frame header"
        );
        if !line.starts_with('#') {
            break;
        }
    }
    let mut fields = line.split(',').map(str::trim);
    ensure!(fields.next() == Some("0"), "Unexpected capture stream");
    let size = fields
        .nth(3)
        .context("Missing packet size")?
        .parse::<usize>()?;
    ensure!((6..=MAX_AU).contains(&size), "Invalid encoded frame size");
    let mut au = vec![0u8; size];
    input.read_exact(&mut au)?;
    Ok(au)
}

// Inspect only the leading NALs, never scan a full picture's compressed data.
fn is_idr(au: &[u8], hevc: bool) -> Result<bool> {
    let mut prefix = 0u8;
    for nal in au.windows(4).filter(|p| p[..3] == [0, 0, 1]) {
        let tag = if hevc {
            (nal[3] >> 1) & 63
        } else {
            nal[3] & 31
        };
        match (hevc, tag) {
            (false, 9) | (true, 35) => {
                ensure!(prefix == 0, "Unexpected access unit boundary");
                prefix = 1;
            }
            (false, 7) | (true, 33) => prefix |= 2,
            (false, 8) | (true, 34) => prefix |= 4,
            (true, 32) => prefix |= 8,
            (false, 5) | (true, 19 | 20) => {
                ensure!(
                    prefix == if hevc { 15 } else { 7 },
                    "IDR is missing parameter sets or AUD"
                );
                return Ok(true);
            }
            (false, 1) | (true, 0..=9) => {
                ensure!(prefix & 1 == 1, "Missing access unit delimiter");
                return Ok(false);
            }
            _ => {}
        }
    }
    bail!("No decodable picture in FFmpeg packet")
}

#[derive(Default)]
struct Queue {
    frames: VecDeque<Vec<u8>>,
    waiting_for_idr: bool,
    dropped: usize,
    last_arrival: Option<Instant>,
}

impl Queue {
    fn push(&mut self, frame: Vec<u8>, idr: bool) {
        self.last_arrival = Some(Instant::now());
        // Dropping arbitrary P-frames would corrupt everything up to the next
        // IDR. Flush stale work and resume only at a self-contained picture.
        if self.frames.len() == QUEUE_SIZE || idr {
            self.dropped += self.frames.len();
            self.frames.clear();
            self.waiting_for_idr = true;
        }
        if idr {
            self.waiting_for_idr = false;
        }
        if self.waiting_for_idr {
            self.dropped += 1;
        } else {
            self.frames.push_back(frame);
        }
    }
}

pub struct Video {
    encoder: &'static str,
    child: Child,
    reader: Option<JoinHandle<Result<()>>>,
    errors: Option<JoinHandle<String>>,
    queue: Arc<Mutex<Queue>>,
}

impl Video {
    /// Call on the setup thread. A failed replacement never touches the old encoder.
    pub fn start(ffmpeg: &Path, width: u32, height: u32, mbps: u32, codec: &str) -> Result<Self> {
        Self::open(
            ffmpeg,
            Format::new(width, height, mbps, codec)?,
            Source::Desktop,
        )
    }

    /// Only the selected window may be captured. Zero means "unspecified" to FFmpeg.
    pub fn window(
        ffmpeg: &Path,
        width: u32,
        height: u32,
        mbps: u32,
        codec: &str,
        hwnd: usize,
    ) -> Result<Self> {
        let handle = NonZeroUsize::new(hwnd).context("Select a window before starting capture")?;
        Self::open(
            ffmpeg,
            Format::new(width, height, mbps, codec)?,
            Source::Window(handle),
        )
    }

    /// Explicit test pattern. All fallback encoders also use the synthetic input.
    pub fn synthetic(
        ffmpeg: &Path,
        width: u32,
        height: u32,
        mbps: u32,
        codec: &str,
    ) -> Result<Self> {
        Self::open(
            ffmpeg,
            Format::new(width, height, mbps, codec)?,
            Source::Synthetic,
        )
    }

    fn open(ffmpeg: &Path, format: Format, source: Source) -> Result<Self> {
        let mut failures = Vec::new();
        for &encoder in format.encoders() {
            match Self::launch(
                format.command(ffmpeg, encoder, source),
                encoder,
                format.hevc,
            ) {
                Ok(video) => return Ok(video),
                Err(err) => {
                    let fault = format!("{err:#}");
                    if source == Source::Desktop
                        && fault.contains("Desktop duplication access denied")
                    {
                        bail!(
                            "Windows denied desktop capture. Check that your desktop is unlocked."
                        );
                    }
                    failures.push(format!("{encoder} {fault}"));
                }
            }
        }
        bail!("Could not start video capture. {}", failures.join(" / "))
    }

    fn launch(mut cmd: Command, encoder: &'static str, hevc: bool) -> Result<Self> {
        let mut video = Self {
            encoder,
            child: cmd.spawn().context("Launching FFmpeg")?,
            reader: None,
            errors: None,
            queue: Arc::default(),
        };
        let mut stderr = video.child.stderr.take().context("Missing FFmpeg stderr")?;
        video.errors = Some(thread::Builder::new().name("video-errors".into()).spawn(
            move || {
                let mut first = Vec::new();
                let _ = stderr.by_ref().take(1024).read_to_end(&mut first);
                let _ = io::copy(&mut stderr, &mut io::sink());
                String::from_utf8_lossy(&first)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string()
            },
        )?);
        let mut input = BufReader::new(video.child.stdout.take().context("Missing FFmpeg stdout")?);
        let queue = Arc::clone(&video.queue);
        let (tx, rx) = mpsc::sync_channel(1);
        video.reader = Some(thread::Builder::new().name("video-input".into()).spawn(
            move || {
                let mut ready = Some(tx);
                loop {
                    let au = read_au(&mut input)?;
                    let idr = is_idr(&au, hevc)?;
                    ensure!(ready.is_none() || idr, "First frame was not an IDR");
                    queue
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Frame queue failed"))?
                        .push(au, idr);
                    if let Some(tx) = ready.take() {
                        if tx.send(()).is_err() {
                            return Ok(());
                        }
                    }
                }
            },
        )?);
        if let Err(err) = rx.recv_timeout(STARTUP) {
            let details = video.stop();
            bail!("Video startup failed ({err}). {details}");
        }
        Ok(video)
    }

    pub fn encoder(&self) -> &str {
        self.encoder
    }

    /// The WebRTC loop must never wait for desktop capture or the encoder.
    pub fn try_frame(&mut self) -> Result<Option<Vec<u8>>> {
        if self.reader.as_ref().is_none_or(|r| r.is_finished()) {
            bail!("Desktop capture ended. Check the Windows desktop and display.");
        }
        let mut queue = match self.queue.try_lock() {
            Ok(queue) => queue,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Poisoned(_)) => bail!("Frame queue failed"),
        };
        if queue
            .last_arrival
            .is_some_and(|last| last.elapsed() >= STARTUP)
        {
            bail!("Desktop capture stalled");
        }
        Ok(queue.frames.pop_front())
    }

    fn stop(&mut self) -> String {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let fault = self
            .reader
            .take()
            .and_then(|r| r.join().ok())
            .and_then(Result::err);
        let stderr = self
            .errors
            .take()
            .and_then(|r| r.join().ok())
            .unwrap_or_default();
        if stderr.is_empty() {
            fault.map(|e| e.to_string()).unwrap_or_default()
        } else {
            stderr
        }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Measure aggregate timing and size, without writing frames to disk or the network.
fn measure(
    mut video: Video,
    hevc: bool,
    begin: Instant,
    samples: usize,
    deadline: Duration,
) -> Result<String> {
    let startup = begin.elapsed();
    let mut frames = 0;
    let mut bytes = 0;
    let mut idrs = 0;
    let mut first = None;
    let mut last = Instant::now();
    let mut intervals = Vec::new();
    while frames < samples {
        ensure!(begin.elapsed() < deadline, "Video measurement timed out");
        if let Some(frame) = video.try_frame()? {
            let now = Instant::now();
            if first.is_none() {
                first = Some(now);
            } else {
                intervals.push(now.duration_since(last));
            }
            last = now;
            frames += 1;
            bytes += frame.len();
            idrs += usize::from(is_idr(&frame, hevc)?);
        } else {
            thread::sleep(Duration::from_millis(1));
        }
    }
    let elapsed = (last - first.context("No captured frames")?).as_secs_f64();
    intervals.sort_unstable();
    let p95 = intervals[intervals.len() * 95 / 100];
    let dropped = video
        .queue
        .lock()
        .map_err(|_| anyhow::anyhow!("Frame queue failed"))?
        .dropped;
    ensure!(idrs >= 2, "Periodic keyframes missing");
    Ok(format!(
        "startup {} ms | {} access units | {} IDR | {:.2} fps | p95 interval {:.1} ms | {:.2} Mbps | {} dropped",
        startup.as_millis(), frames, idrs, (frames - 1) as f64 / elapsed,
        p95.as_secs_f64() * 1000.0, bytes as f64 * 8.0 / elapsed / 1_000_000.0, dropped
    ))
}

pub fn benchmark(ffmpeg: &Path) -> Result<()> {
    println!("Testing desktop capture and H.264 at 1920x1200, 60 fps, 25 Mbps...");
    let begin = Instant::now();
    let video = Video::start(ffmpeg, 1920, 1200, 25, "h264")?;
    let encoder = video.encoder;
    let stats = measure(video, false, begin, 181, Duration::from_secs(25))?;
    println!("{encoder} | {stats}");
    println!("This measures host output cadence. Static screens can repeat. Phone rendering and latency need a connected phone.");
    Ok(())
}

/// Explicit CLI diagnostic. Test every encoder in isolation, with no fallback,
/// capture, network, or permanent change to encoder selection.
pub fn encoder_report(ffmpeg: &Path) -> Result<()> {
    println!("Synthetic video only | 1920x1200 | 60 fps target | 25 Mbps peak");
    let mut avc_ok = false;
    for codec in ["h264", "hevc"] {
        let format = Format::new(1920, 1200, 25, codec)?;
        for &encoder in format.encoders() {
            let begin = Instant::now();
            let cmd = format.command(ffmpeg, encoder, Source::Synthetic);
            let result = Video::launch(cmd, encoder, format.hevc).and_then(|video| {
                measure(
                    video,
                    format.hevc,
                    begin,
                    61,
                    STARTUP + Duration::from_secs(2),
                )
            });
            match result {
                Ok(stats) => {
                    avc_ok |= !format.hevc;
                    println!("{encoder:12} | OK | {stats}");
                }
                Err(err) => println!("{encoder:12} | Unavailable | {err:#}"),
            }
        }
    }
    println!("OK means the encoder produced framed video with periodic IDRs. Desktop capture, network and phone playback are separate tests.");
    ensure!(avc_ok, "No H.264 encoder passed the synthetic test");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires interactive Windows and FFmpeg gfxcapture"]
    fn isolated_window_video() -> Result<()> {
        use std::ptr::{null, null_mut};
        use windows_sys::{core::w, Win32::UI::WindowsAndMessaging::*};
        let ffmpeg = crate::worker::ffmpeg()?;
        // Create our own non-activating test card. Never select the foreground
        // window or the full display, and never save or transmit any frames.
        let h = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Luma Desk window test"),
                WS_POPUP | WS_DISABLED,
                0,
                0,
                384,
                256,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        ensure!(!h.is_null(), "Cannot create window test card");
        unsafe {
            SetWindowPos(
                h,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
        let hwnd = h as usize;
        let task = thread::spawn(move || -> Result<String> {
            let t = Instant::now();
            let source = Video::window(&ffmpeg, 1920, 1200, 25, "h264", hwnd)?;
            measure(source, false, t, 61, Duration::from_secs(22))
        });
        unsafe {
            let mut msg = MSG::default();
            while !task.is_finished() {
                while PeekMessageW(&mut msg, h, 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                thread::sleep(Duration::from_millis(8));
            }
            DestroyWindow(h);
        }
        println!("{}", task.join().unwrap()?);
        Ok(())
    }

    #[test]
    fn capture_levels_match_the_sixty_fps_ladder() {
        for (width, height, avc, hevc) in [
            (832, 520, "3.1", "3.1"),
            (1152, 720, "3.2", "4.0"),
            (1728, 1080, "4.2", "4.1"),
            (1920, 1200, "5.0", "5.0"),
            (2880, 1800, "5.2", "5.1"),
        ] {
            assert_eq!(Format::new(width, height, 8, "h264").unwrap().level, avc);
            assert_eq!(Format::new(width, height, 8, "hevc").unwrap().level, hevc);
        }
        assert_eq!(Format::new(1920, 1200, 40, "hevc").unwrap().mbps, 25);
        assert!(Format::new(1729, 1080, 8, "h264").is_err());
        assert!(Format::new(1728, 1080, 8, "other").is_err());
    }

    #[test]
    fn synthetic_uses_only_a_test_pattern_even_on_fallback() {
        for codec in ["h264", "hevc"] {
            let format = Format::new(1728, 1080, 12, codec).unwrap();
            for encoder in format.encoders() {
                let cmd = format.command(Path::new("ffmpeg.exe"), encoder, Source::Synthetic);
                let args = cmd
                    .get_args()
                    .map(|s| s.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" ");
                assert!(args.contains("testsrc2="));
                assert!(!args.contains("ddagrab"));
                assert!(!args.contains("gfxcapture"));
                assert!(!args.contains("://"));
            }
        }
    }

    #[test]
    fn window_fallback_never_captures_another_source() {
        let ffmpeg = Path::new("ffmpeg.exe");
        let source = Source::Window(NonZeroUsize::new(424242).unwrap());
        for codec in ["h264", "hevc"] {
            let format = Format::new(1920, 1200, 25, codec).unwrap();
            for encoder in format.encoders() {
                let cmd = format.command(ffmpeg, encoder, source);
                let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
                let inputs: Vec<_> = args
                    .windows(2)
                    .filter(|a| a[0] == "-i")
                    .map(|a| a[1])
                    .collect();
                assert_eq!(inputs, ["gfxcapture=hwnd=424242:capture_border=1:display_border=1:width=1920:height=1200:resize_mode=scale_aspect:max_framerate=60:dup_frames=1:output_fmt=bgra"]);
                assert!(!args.iter().any(|s| s.contains("ddagrab")));
            }
        }
        let err = Video::window(ffmpeg, 1920, 1200, 25, "h264", 0)
            .err()
            .unwrap();
        assert!(err.to_string().contains("Select a window"));
    }

    #[test]
    fn quick_sync_preserves_fallback_order_and_low_delay_profiles() {
        let avc = Format::new(1920, 1200, 25, "h264").unwrap();
        let hevc = Format::new(2880, 1800, 40, "hevc").unwrap();
        assert_eq!(
            avc.encoders(),
            ["h264_amf", "h264_nvenc", "h264_qsv", "libx264"]
        );
        assert_eq!(hevc.encoders(), ["hevc_amf", "hevc_nvenc", "hevc_qsv"]);
        for (format, encoder, profile, level) in [
            (avc, "h264_qsv", "baseline", "50"),
            (hevc, "hevc_qsv", "main", "51"),
        ] {
            let cmd = format.command(Path::new("ffmpeg.exe"), encoder, Source::Desktop);
            let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
            let option = |key: &str| args.windows(2).find(|a| a[0] == key).map(|a| a[1]);
            assert_eq!(option("-c:v"), Some(encoder));
            assert_eq!(option("-profile:v"), Some(profile));
            assert_eq!(option("-level:v"), Some(level));
            assert_eq!(option("-async_depth"), Some("1"));
            assert_eq!(option("-bf"), Some("0"));
            assert_eq!(option("-aud"), Some("1"));
            assert_eq!(option("-forced_idr"), Some("1"));
            assert_eq!(option("-idr_interval"), Some("0"));
            assert!(option("-vf").unwrap().contains("format=nv12,settb=1/60"));
            if format.hevc {
                assert_eq!(option("-tier"), Some("main"));
                assert_eq!(option("-gpb"), Some("0"));
                assert_eq!(option("-look_ahead"), None);
            } else {
                assert_eq!(option("-look_ahead"), Some("0"));
                assert_eq!(option("-repeat_pps"), Some("1"));
                assert_eq!(option("-b:v"), Some("23750k"));
                assert_eq!(option("-maxrate"), Some("25M"));
            }
        }
    }

    #[test]
    fn static_pictures_keep_recovery_frames_without_cbr_padding() {
        for codec in ["h264", "hevc"] {
            let format = Format::new(1920, 1200, 25, codec).unwrap();
            for encoder in format.encoders() {
                let cmd = format.command(Path::new("ffmpeg.exe"), encoder, Source::Desktop);
                let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
                assert!(args
                    .iter()
                    .any(|a| a.contains("framerate=60:draw_mouse=1:dup_frames=1")));
                assert!(args.windows(2).any(|pair| pair == ["-g", "30"]));
                assert!(args.windows(2).any(|pair| pair == ["-maxrate", "25M"]));
                if encoder.ends_with("_amf") {
                    assert!(args.windows(2).any(|pair| pair == ["-filler_data", "0"]));
                } else if encoder.ends_with("_nvenc") {
                    assert!(args.windows(2).any(|pair| pair == ["-rc", "vbr"]));
                }
            }
        }
    }

    #[test]
    fn short_pipe_reads_do_not_split_a_picture_or_require_a_future_frame() {
        let mut data = b"#tb 0: 1/60\n0, 1, 1, 1, 10, 0x123, F=0x0\n".to_vec();
        let frame = [0, 0, 0, 1, 9, 16, 0, 0, 1, 65];
        data.extend(frame);
        let mut pipe = BufReader::with_capacity(2, &data[..]);
        let packet = read_au(&mut pipe).unwrap();
        assert_eq!(packet, frame);
        assert!(!is_idr(&packet, false).unwrap());
        assert!(read_au(&mut pipe).is_err());
        assert!(read_au(&mut &b"0,0,0,1,99999999,0\n"[..]).is_err());
        assert!(read_au(&mut &b"0,0,0,1,10000,0\nshort"[..]).is_err());
    }

    #[test]
    fn each_codec_requires_aud_and_parameter_sets() {
        let avc = [0, 0, 0, 1, 9, 0, 0, 1, 103, 0, 0, 1, 104, 0, 0, 1, 101];
        let hevc = [
            0, 0, 1, 70, 0, 0, 1, 64, 0, 0, 1, 66, 0, 0, 1, 68, 0, 0, 1, 40,
        ];
        assert!(is_idr(&avc, false).unwrap());
        assert!(is_idr(&hevc, true).unwrap());
        assert!(is_idr(&avc[5..], false).is_err());
        assert!(is_idr(&hevc[8..], true).is_err());
        assert!(is_idr(&[0, 0, 1, 9, 0, 0, 1, 101], false).is_err());
    }

    #[test]
    fn overflow_drops_the_entire_prediction_chain() {
        let mut q = Queue::default();
        q.push(vec![0], true);
        for i in 1..=10 {
            q.push(vec![i], false);
        }
        assert_eq!(q.dropped, 11);
        assert!(q.frames.is_empty());
        q.push(vec![30], true);
        q.push(vec![31], false);
        assert_eq!(q.frames, [vec![30], vec![31]]);
    }
}
