use crate::{lab, stream, STOP};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::Ipv4Addr,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr,
    sync::mpsc,
    thread,
    time::Duration,
};
use windows_sys::Win32::{Foundation::CloseHandle, System::JobObjects::*};

pub fn ffmpeg() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let local = exe.with_file_name("ffmpeg.exe");
    if local.is_file() {
        return Ok(local);
    }
    // Never resolve executables relative to the working directory.
    for d in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        if d.is_absolute() && d.join("ffmpeg.exe").is_file() {
            return Ok(d.join("ffmpeg.exe").canonicalize()?);
        }
    }
    bail!("FFmpeg is missing. Put ffmpeg.exe beside Luma Desk and reopen it.")
}
struct Job(isize);
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as _);
        }
    }
}
impl Job {
    fn assign(child: &Child) -> Result<Self> {
        unsafe {
            let h = CreateJobObjectW(ptr::null(), ptr::null());
            if h.is_null() {
                bail!("Cannot create Windows job")
            }
            let j = Self(h as isize);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            ensure!(
                SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    ptr::from_ref(&limits).cast(),
                    std::mem::size_of_val(&limits) as u32
                ) != 0
                    && AssignProcessToJobObject(h, child.as_raw_handle()) != 0,
                "Cannot contain streaming worker"
            );
            Ok(j)
        }
    }
}
pub struct Active {
    child: Child,
    _job: Job,
    pub peer: Ipv4Addr,
}
impl Active {
    pub fn done(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
    pub fn launch(
        ffmpeg: &Path,
        local: Ipv4Addr,
        peer: Ipv4Addr,
        offer: &str,
    ) -> Result<(Self, Value)> {
        let mut c = Command::new(std::env::current_exe()?);
        c.arg("--stream");
        if lab() {
            c.arg("--lab");
        }
        let mut child = c
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let job = match Job::assign(&child) {
            Ok(j) => j,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        let mut active = Active {
            child,
            _job: job,
            peer,
        };
        let child = &mut active.child;
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if lab() {
                    eprintln!("worker: {line}")
                }
            }
        });
        writeln!(
            child.stdin.as_mut().unwrap(),
            "{}",
            json!({"local":local,"peer":peer,"offer":offer,"ffmpeg":ffmpeg})
        )?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut br = BufReader::new(out);
            let mut line = String::new();
            let _ = br.by_ref().take(128 * 1024).read_line(&mut line);
            let _ = tx.send(line);
            let _ = std::io::copy(&mut br, &mut std::io::sink());
        });
        let reply = rx
            .recv_timeout(Duration::from_secs(10))
            .context("RTC negotiation timed out")?;
        let v: Value = serde_json::from_str(&reply)
            .context("Check that Windows is unlocked and the browser supports WebRTC")?;
        ensure!(
            v["type"] == "answer" && v["sdp"].is_string(),
            "No compatible WebRTC answer"
        );
        Ok((active, v))
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        for _ in 0..35 {
            if self.done() {
                return;
            }
            thread::sleep(Duration::from_millis(20))
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
pub fn child() -> Result<()> {
    let mut msg = String::new();
    std::io::stdin().read_line(&mut msg)?;
    let v: Value = serde_json::from_str(&msg)?;
    thread::spawn(|| {
        let _ = std::io::stdin().read_line(&mut String::new());
        STOP.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let local: Ipv4Addr = serde_json::from_value(v["local"].clone())?;
    let peer: Ipv4Addr = serde_json::from_value(v["peer"].clone())?;
    ensure!(
        if lab() {
            local.is_loopback() && peer.is_loopback()
        } else {
            local.is_private() && peer.is_private()
        },
        "Invalid network"
    );
    let ff = ffmpeg()?;
    ensure!(
        Some(ff.as_path()) == v["ffmpeg"].as_str().map(Path::new),
        "FFmpeg changed"
    );
    stream::run(
        &ff,
        local,
        peer,
        v["offer"].as_str().context("Missing SDP")?,
        crate::RTC,
        lab(),
    )
}
