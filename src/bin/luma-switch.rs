//! On-demand Windows switch. No listener, polling service or browser required.
#![windows_subsystem = "windows"]
use anyhow::{bail, ensure, Context, Result};
use std::{
    ffi::OsString,
    net::Ipv4Addr,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::{null, null_mut},
    thread::sleep,
    time::{Duration, Instant},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::*,
        NetworkManagement::IpHelper::*,
        Networking::WinSock::AF_INET,
        System::{LibraryLoader::GetModuleHandleW, Threading::*},
        UI::{Controls::*, WindowsAndMessaging::*},
    },
};

const CHANGE: i32 = 101;
const SETTINGS: i32 = 102;
const TRAY_CLASS: *const u16 = w!("LumaDeskTrayWindow");
const TRAY_SETTINGS: usize = 1;
const TRAY_QUIT: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Host {
    window: HWND,
    pid: u32,
}

fn find(exe: &Path, class: *const u16) -> Result<Option<Host>> {
    unsafe {
        let window = FindWindowW(class, null());
        if window.is_null() {
            return Ok(None);
        }
        let mut pid = 0;
        ensure!(
            GetWindowThreadProcessId(window, &mut pid) != 0,
            "Tray closed. Try again."
        );
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        ensure!(!h.is_null(), "Cannot verify the running host.");
        let mut buf = vec![0; 32768];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n);
        CloseHandle(h);
        ensure!(ok != 0, "Cannot verify the running host path.");
        let path = PathBuf::from(OsString::from_wide(&buf[..n as usize]));
        ensure!(
            path.canonicalize()? == exe.canonicalize()?,
            "Another copy of Luma Desk is running. Use its own tray menu."
        );
        Ok(Some(Host { window, pid }))
    }
}

// Read the host's own listener state without touching the local dashboard key.
fn listening(pid: u32) -> Result<bool> {
    let mut bytes = 0;
    let mut buf: Vec<u32> = Vec::new();
    for _ in 0..4 {
        let code = unsafe {
            GetExtendedTcpTable(
                if buf.is_empty() {
                    null_mut()
                } else {
                    buf.as_mut_ptr().cast()
                },
                &mut bytes,
                0,
                AF_INET.into(),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if code == ERROR_INSUFFICIENT_BUFFER {
            buf.resize((bytes as usize).div_ceil(4), 0);
            continue;
        }
        ensure!(
            code == NO_ERROR && !buf.is_empty(),
            "Cannot check the phone listener."
        );
        let count = buf[0] as usize;
        ensure!(
            count <= (buf.len() - 1) / 6,
            "Unexpected Windows TCP table."
        );
        // MIB_TCPROW_OWNER_PID holds six DWORDs, including a network-order port.
        return Ok(buf[1..].as_chunks::<6>().0.iter().take(count).any(|row| {
            row[5] == pid
                && u16::from_be(row[2] as u16) == 8443
                && Ipv4Addr::from(row[1].to_ne_bytes()).is_private()
        }));
    }
    bail!("Network changed. Reopen the switch.")
}

fn send(host: Host, cmd: usize) -> Result<()> {
    let mut owner = 0;
    unsafe {
        GetWindowThreadProcessId(host.window, &mut owner);
        ensure!(
            owner == host.pid && PostMessageW(host.window, WM_COMMAND, cmd, 0) != 0,
            "The tray changed. Reopen the switch."
        );
    }
    Ok(())
}

fn launch(exe: &Path, background: bool) -> Result<()> {
    let mut c = Command::new(exe);
    if background {
        c.arg("--background");
    }
    c.current_dir(exe.parent().context("Missing installation folder")?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot start the installed Luma Desk host")?;
    Ok(())
}

fn wait_for_change(exe: &Path, before: Option<Host>) -> Result<()> {
    let start = Instant::now();
    loop {
        let now = find(exe, TRAY_CLASS)?;
        if before.is_some() && now.is_none() {
            return Ok(());
        }
        if before.is_none() {
            if let Some(host) = now {
                if listening(host.pid)? || start.elapsed() > Duration::from_secs(3) {
                    return Ok(());
                }
            }
        }
        ensure!(
            start.elapsed() < Duration::from_secs(6),
            "Luma Desk did not finish changing state. Check its tray icon."
        );
        sleep(Duration::from_millis(100));
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum State {
    Off,
    Local,
    Ready,
}
impl State {
    fn read(host: Option<Host>) -> Result<Self> {
        Ok(match host {
            None => Self::Off,
            Some(h) if listening(h.pid)? => Self::Ready,
            _ => Self::Local,
        })
    }

    fn dialog(self) -> Result<i32> {
        let (title, body, change) = match self {
            Self::Off => (
                w!("Luma Desk is off"),
                w!("Your phone cannot connect. Your pairing is saved."),
                w!("Start hosting\nUse the saved home network without opening a browser.")),
            Self::Local => (
                w!("Waiting for a home network"),
                w!("The app is running, but your phone cannot connect. Rejoin your home Wi-Fi or open settings to enable hosting."),
                w!("Stop Luma Desk\nQuit the tray app. Keep your phone pairing.")),
            Self::Ready => (
                w!("Hosting is on"),
                w!("Open https://laptop.local:8443/ on your paired phone. You can close this window and your laptop browser."),
                w!("Stop hosting\nDisconnect the phone and quit Luma Desk. Keep your pairing.")),
        };
        let buttons = [
            TASKDIALOG_BUTTON {
                nButtonID: CHANGE,
                pszButtonText: change,
            },
            TASKDIALOG_BUTTON {
                nButtonID: SETTINGS,
                pszButtonText: if self == Self::Off {
                    w!("Start and open settings\nSet up the network or pair your phone in the browser.")
                } else {
                    w!("Open settings\nManage pairing and network access in the browser.")
                },
            },
        ];
        let config = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            hInstance: unsafe { GetModuleHandleW(null()) },
            dwFlags: TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION,
            dwCommonButtons: TDCBF_CLOSE_BUTTON,
            pszWindowTitle: w!("Luma Desk Switch"),
            Anonymous1: TASKDIALOGCONFIG_0 {
                pszMainIcon: 101usize as _,
            },
            pszMainInstruction: title,
            pszContent: body,
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: IDCLOSE,
            ..Default::default()
        };
        let mut chosen = 0;
        let code = unsafe { TaskDialogIndirect(&config, &mut chosen, null_mut(), null_mut()) };
        ensure!(code >= 0, "Windows could not open the switch ({code:#x}).");
        Ok(chosen)
    }
}

fn run(status_only: bool) -> Result<()> {
    let exe = std::env::current_exe()?.with_file_name("LumaDesk.exe");
    ensure!(exe.is_file(), "Install the switch beside LumaDesk.exe.");
    loop {
        let host = find(&exe, TRAY_CLASS)?;
        let state = State::read(host)?;
        if status_only {
            println!("{state:?}");
            return Ok(());
        }
        let choice = state.dialog()?;
        if !matches!(choice, CHANGE | SETTINGS) {
            return Ok(());
        }
        // A stale dialog must never stop a freshly started host.
        if find(&exe, TRAY_CLASS)? != host {
            continue;
        }
        match (choice, host) {
            (SETTINGS, Some(h)) => return send(h, TRAY_SETTINGS),
            (SETTINGS, None) => return launch(&exe, false),
            (_, Some(h)) => send(h, TRAY_QUIT)?,
            (_, None) => launch(&exe, true)?,
        }
        wait_for_change(&exe, host)?;
    }
}

fn main() {
    let status_only = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--status");
    if let Err(e) = run(status_only) {
        if status_only {
            eprintln!("{e:#}");
        } else {
            let msg: Vec<_> = format!("{e:#}").encode_utf16().chain([0]).collect();
            unsafe {
                MessageBoxW(
                    null_mut(),
                    msg.as_ptr(),
                    w!("Luma Desk Switch"),
                    MB_ICONERROR,
                );
            }
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_host_is_off() {
        assert_eq!(State::read(None).unwrap(), State::Off);
    }
    #[test]
    fn tray_dispatch_checks_identity_and_does_not_touch_real_host() {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = w!("LumaDeskSwitchUnitTest");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&wc), 0);
            let window = CreateWindowExW(
                0,
                class,
                w!("Test"),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!window.is_null());
            let path = std::env::current_exe().unwrap();
            let host = find(&path, class).unwrap().unwrap();
            assert!(find(path.parent().unwrap(), class).is_err());
            assert_eq!(State::read(Some(host)).unwrap(), State::Local);
            assert!(send(Host { pid: 0, ..host }, TRAY_QUIT).is_err());
            for command in [TRAY_SETTINGS, TRAY_QUIT] {
                send(host, command).unwrap();
                let mut msg = MSG::default();
                assert_ne!(
                    PeekMessageW(&mut msg, window, WM_COMMAND, WM_COMMAND, PM_REMOVE),
                    0
                );
                assert_eq!(msg.wParam, command);
            }
            DestroyWindow(window);
            UnregisterClassW(class, instance);
            assert!(find(&path, class).unwrap().is_none());
        }
    }
}
