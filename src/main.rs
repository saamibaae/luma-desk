#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod app;
mod controls;
mod framing;
mod http;
mod identity;
mod lan;
mod listening;
mod mirror;
mod routing;
mod sound;
mod speakers;
mod stream;
mod tab;
mod tray;
mod video;
mod worker;
use anyhow::Result;
use std::{env, path::PathBuf, sync::atomic::AtomicBool};
const ADMIN: u16 = if cfg!(feature = "idle-test") {
    47891
} else {
    47890
};
const HTTPS: u16 = if cfg!(feature = "idle-test") {
    18443
} else {
    8443
};
const BOOT: u16 = if cfg!(feature = "idle-test") {
    18444
} else {
    8444
};
const RTC: u16 = 47778;
pub static STOP: AtomicBool = AtomicBool::new(false);
fn has(arg: &str) -> bool {
    env::args().any(|a| a == arg)
}
fn lab() -> bool {
    cfg!(feature = "lab") && has("--lab")
}

// Own only a directory we created exclusively for this lab invocation.
struct LabDir(PathBuf);
impl LabDir {
    fn create() -> std::io::Result<Self> {
        let path = env::temp_dir().join(format!("luma-lab-{}", identity::token()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for LabDir {
    fn drop(&mut self) {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if !std::fs::symlink_metadata(&self.0)
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
        {
            return;
        }
        for name in ["identity.dat", "identity.new"] {
            let _ = std::fs::remove_file(self.0.join(name));
        }
        if let Err(e) = std::fs::remove_dir(&self.0) {
            eprintln!("Lab directory cleanup failed: {e}");
        }
    }
}

fn start() -> Result<()> {
    if has("--lab") && !lab() {
        anyhow::bail!("This build does not contain the test harness")
    }
    if lab() && has("--benchmark") {
        anyhow::bail!("Live desktop benchmarking is unavailable in lab mode")
    }
    if has("--speaker-route") {
        anyhow::ensure!(!lab(), "No routing in simulation");
        return routing::serve();
    }
    if has("--stream") {
        return worker::child();
    }
    if has("--encoders") {
        return video::encoder_report(&worker::ffmpeg()?);
    }
    if has("--benchmark") {
        return video::benchmark(&worker::ffmpeg()?);
    }
    if has("--check") {
        println!(
            "Private network interfaces: {}. FFmpeg installed: {}",
            lan::networks()?.len(),
            worker::ffmpeg().is_ok()
        );
        return Ok(());
    }
    if !lab() && tray::existing() {
        return Ok(());
    }
    let lab_dir = lab().then(LabDir::create).transpose()?;
    let dir = if let Some(temp) = &lab_dir {
        temp.0.clone()
    } else {
        PathBuf::from(
            env::var_os("LOCALAPPDATA")
                .ok_or_else(|| anyhow::anyhow!("LocalAppData unavailable"))?,
        )
        .join("Luma Desk")
        .join("data")
    };
    let app = app::App::new(dir)?;
    let _server = http::listen(app.clone(), ADMIN, None)?;
    if lab() {
        println!("{}", tray::dashboard(&app.secret));
        std::io::Write::flush(&mut std::io::stdout())?;
        if has("--tray-check") {
            return tray::run(app, true);
        }
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        app.disconnect();
        return Ok(());
    }
    tray::run(app, has("--background"))
}
fn main() {
    if let Err(e) = start() {
        if lab()
            || has("--speaker-route")
            || has("--stream")
            || has("--check")
            || has("--benchmark")
            || has("--encoders")
        {
            eprintln!("{e:#}")
        } else {
            tray::error(&format!("{e:#}"))
        }
        std::process::exit(1)
    }
}
