use crate::{lab, speakers::SpeakerMute, stream, STOP};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::Ipv4Addr,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    ptr,
    sync::{atomic::Ordering, mpsc, Arc, Mutex, OnceLock},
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

fn read_record(reader: &mut impl BufRead, limit: u64) -> Result<Option<String>> {
    let mut line = String::new();
    if reader.by_ref().take(limit).read_line(&mut line)? == 0 {
        return Ok(None);
    }
    ensure!(
        line.ends_with('\n'),
        "Incomplete or oversized worker message"
    );
    Ok(Some(line))
}

fn read_answer(reader: &mut impl BufRead) -> Result<Value> {
    let line = read_record(reader, 128 * 1024)?.context("Worker closed before SDP answer")?;
    let answer: Value = serde_json::from_str(&line)
        .context("Check that Windows is unlocked and the browser supports WebRTC")?;
    ensure!(
        answer["type"] == "answer" && answer["sdp"].is_string(),
        "No compatible WebRTC answer"
    );
    Ok(answer)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Tab {
    port: u16,
    key: String,
    proof: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Update {
    Tab(Option<Tab>),
    Mute(bool),
}

#[derive(Default)]
struct Bridge {
    stdin: Option<ChildStdin>,
    tab: Value,
}

impl Bridge {
    fn close(&mut self) {
        self.stdin.take();
        self.tab = Value::Null;
    }
}

// This parent thread alone owns the COM interfaces. Closing the pipe (including
// a killed worker) drops the mute guard here, independent of worker cleanup.
fn monitor(reader: &mut impl BufRead, bridge: &Mutex<Bridge>, test: bool) -> Result<()> {
    let mut mute = None;
    while let Some(line) = read_record(reader, 4096)? {
        match serde_json::from_str::<Update>(&line)? {
            Update::Tab(tab) => {
                if let Some(t) = &tab {
                    ensure!(
                        t.port != 0 && !t.key.is_empty() && !t.proof.is_empty() && t.key != t.proof,
                        "Invalid tab status"
                    );
                }
                bridge.lock().unwrap().tab = serde_json::to_value(tab)?;
            }
            Update::Mute(on) => {
                if bridge.lock().unwrap().stdin.is_none() {
                    break;
                }
                let ok = if test {
                    true
                } else if on {
                    if mute.is_none() {
                        mute = SpeakerMute::acquire().ok();
                    }
                    mute.is_some()
                } else {
                    mute.take().is_none_or(|mut guard| guard.restore().is_ok())
                };
                let mut state = bridge.lock().unwrap();
                let Some(input) = &mut state.stdin else { break };
                writeln!(input, "{ok}")?;
                input.flush()?;
            }
        }
    }
    Ok(())
}

pub struct Active {
    child: Child,
    job: Option<Job>,
    bridge: Arc<Mutex<Bridge>>,
    monitor: Option<thread::JoinHandle<()>>,
    pub peer: Ipv4Addr,
}
impl Active {
    pub fn tab(&self) -> Value {
        self.bridge.lock().unwrap().tab.clone()
    }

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
        let bridge = Arc::new(Mutex::new(Bridge::default()));
        let mut active = Active {
            child,
            job: Some(job),
            bridge: bridge.clone(),
            monitor: None,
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
        bridge.lock().unwrap().stdin = child.stdin.take();
        let (tx, rx) = mpsc::channel();
        active.monitor = Some(thread::spawn(move || {
            let mut br = BufReader::new(out);
            let answer = read_answer(&mut br);
            let ready = answer.is_ok();
            if tx.send(answer).is_ok() && ready {
                let _ = monitor(&mut br, &bridge, lab());
            }
            bridge.lock().unwrap().close();
        }));
        let reply = rx
            .recv_timeout(Duration::from_secs(10))
            .context("RTC negotiation timed out")??;
        Ok((active, reply))
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        self.bridge.lock().unwrap().close();
        for _ in 0..35 {
            if self.done() {
                break;
            }
            thread::sleep(Duration::from_millis(20))
        }
        if !self.done() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // Close any remaining encoder handles before waiting for stdout EOF.
        drop(self.job.take());
        if let Some(monitor) = self.monitor.take() {
            let _ = monitor.join();
        }
    }
}

// In a worker process there is one control channel. Serialize each request
// with its reply, and end the session if a late reply could be misattributed.
static MUTE_ACK: OnceLock<Mutex<mpsc::Receiver<bool>>> = OnceLock::new();

pub fn request_mute(enabled: bool) -> Result<()> {
    let ack = MUTE_ACK
        .get()
        .context("Missing speaker control pipe")?
        .lock()
        .unwrap();
    ensure!(!STOP.load(Ordering::SeqCst), "Session is ending");
    {
        let mut output = std::io::stdout().lock();
        writeln!(output, "{}", json!({"mute": enabled}))?;
        output.flush()?;
    }
    match ack.recv_timeout(Duration::from_secs(2)) {
        Ok(true) => Ok(()),
        Ok(false) => bail!("Windows could not change the speaker mute setting"),
        Err(_) => {
            STOP.store(true, Ordering::SeqCst);
            bail!("No speaker control response from the host")
        }
    }
}

pub fn child() -> Result<()> {
    let msg = read_record(&mut std::io::stdin().lock(), 1024 * 1024)?.context("No worker offer")?;
    let v: Value = serde_json::from_str(&msg)?;
    let (tx, rx) = mpsc::sync_channel(1);
    ensure!(
        MUTE_ACK.set(Mutex::new(rx)).is_ok(),
        "Control pipe already open"
    );
    thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Ok(Some(line)) = read_record(&mut input, 16) {
            let Ok(reply) = serde_json::from_str::<bool>(&line) else {
                break;
            };
            if tx.try_send(reply).is_err() {
                break;
            }
        }
        STOP.store(true, Ordering::SeqCst);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_records_are_bounded_and_complete() {
        assert!(read_record(&mut &b"1234\n"[..], 4).is_err());
        assert!(read_record(&mut &b"true"[..], 16).is_err());
        assert!(read_record(&mut &b""[..], 16).unwrap().is_none());
        assert!(serde_json::from_str::<Update>(r#"{"mute":"true"}"#).is_err());
    }

    #[test]
    fn tab_status_preserves_proof_and_clears_on_null() -> Result<()> {
        let shared = Mutex::new(Bridge::default());
        let tab = json!({"port":18445, "key":"local", "proof":"pair"});
        let line = format!("{}\n", json!({"tab":tab}));
        monitor(&mut line.as_bytes(), &shared, true)?;
        assert_eq!(shared.lock().unwrap().tab, tab);
        monitor(&mut &b"{\"tab\":null}\n"[..], &shared, true)?;
        assert!(shared.lock().unwrap().tab.is_null());
        Ok(())
    }
}
