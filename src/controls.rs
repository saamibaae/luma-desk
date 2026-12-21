//! Controls for a single authenticated, interactive user session. No input
//! hooks, shell command strings, stored clipboard contents, or access to secure desktops.
mod touch;
use crate::framing::{self, Target};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    mem::{size_of, size_of_val},
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::{
    core::w,
    Win32::{
        Devices::Display::*,
        Foundation::*,
        Graphics::Gdi::*,
        Security::{Cryptography::*, *},
        Storage::FileSystem::*,
        System::{
            DataExchange::*,
            LibraryLoader::GetModuleHandleW,
            Memory::*,
            Power::{SetSuspendState, SetThreadExecutionState, ES_DISPLAY_REQUIRED},
            RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
            Shutdown::*,
            StationsAndDesktops::*,
            SystemInformation::GetSystemDirectoryW,
            Threading::*,
            IO::DeviceIoControl,
        },
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

pub struct Controls {
    touch: touch::Touch,
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u32>,
    remainder: [f64; 2],
    curtain: Option<Overlay>,
    latency: Option<Overlay>,
    pending: Option<Confirmation>,
    selected: Option<Target>,
    outside: bool,
}

impl Controls {
    pub fn new() -> Result<Self> {
        ensure!(ordinary_desktop(), "Unlock Windows locally first");
        Ok(Self {
            touch: touch::Touch::default(),
            keys: BTreeSet::new(),
            buttons: BTreeSet::new(),
            remainder: [0.; 2],
            curtain: None,
            latency: None,
            pending: None,
            selected: None,
            outside: false,
        })
    }

    pub fn is_unlocked(&self) -> bool {
        let unlocked = ordinary_desktop();
        if let Some(c) = &self.curtain {
            c.heartbeat.store(unlocked, Ordering::Release);
        }
        if let Some(c) = &self.latency {
            c.heartbeat.store(unlocked, Ordering::Release);
        }
        unlocked && self.selected.is_none_or(|target| target.bounds().is_ok())
    }

    pub fn window_source(&mut self, on: bool) -> Result<Option<usize>> {
        self.touch.cancel()?;
        ensure!(self.is_unlocked(), "Unlock Windows or reconnect first");
        let target = if on {
            Some(Target::foreground()?)
        } else {
            None
        };
        self.release();
        self.outside = false;
        self.selected = target;
        Ok(target.map(|t| t.handle))
    }

    fn release(&mut self) {
        let _ = self.touch.cancel();
        for key in std::mem::take(&mut self.keys) {
            let _ = send(&[key_input(key, false)]);
        }
        for up in std::mem::take(&mut self.buttons) {
            let _ = send(&[mouse(up, 0, 0, 0)]);
        }
        self.remainder = [0.; 2];
    }

    pub fn handle(&mut self, msg: &Value) -> Result<Option<Value>> {
        let result = self.checked(msg);
        if result.is_err() {
            if self.selected.is_some() && matches!(msg["t"].as_str(), Some("point" | "move")) {
                self.outside = true;
            }
            let _ = self.touch.cancel();
        }
        result
    }

    fn checked(&mut self, msg: &Value) -> Result<Option<Value>> {
        ensure!(self.is_unlocked(), "Unlock Windows locally first");
        let event = string(msg, "t")?;
        if event == "touch" {
            self.touch.handle(msg, self.selected)?;
            return Ok(None);
        }
        if matches!(event, "point" | "move" | "button" | "wheel") {
            self.touch.cancel()?;
        }
        if let Some(window) = self.selected {
            match event {
                "button" | "wheel" if event == "wheel" || msg["down"] == true => {
                    if self.outside {
                        return Ok(None);
                    }
                    window.accepts_input(true)?;
                }
                "key" if msg["down"] == true => window.accepts_input(false)?,
                "point" => {
                    self.outside = true;
                    window.accepts_input(false)?;
                }
                "text" | "move" => window.accepts_input(false)?,
                "launch" | "latency" | "focusWindow" => bail!("Show desktop first"),
                _ => {}
            }
        }
        match event {
            "focusWindow" => return Ok(Some(Target::foreground()?.bounds()?.focus())),
            "point" => {
                let (mut x, mut y) = (number(msg, "x")?, number(msg, "y")?);
                if let Some(window) = self.selected {
                    let Ok(mapped) = window.bounds()?.map_point(x, y) else {
                        return Ok(None);
                    };
                    (x, y) = mapped;
                }
                let (x, y) = (absolute(x)?, absolute(y)?);
                self.remainder = [0.; 2];
                send(&[mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, x, y, 0)])?;
                self.outside = false;
            }
            "move" => {
                let dx = number(msg, "dx")?.clamp(-8192., 8192.);
                let dy = number(msg, "dy")?.clamp(-8192., 8192.);
                let x = accumulate(&mut self.remainder[0], dx);
                let y = accumulate(&mut self.remainder[1], dy);
                if x != 0 || y != 0 {
                    send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0)])?;
                    self.outside = false;
                }
                if msg["follow"] == true && self.selected.is_none() {
                    return Ok(framing::cursor());
                }
            }
            "button" => {
                let (press, lift) = match string(msg, "button")? {
                    "left" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
                    "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
                    "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
                    _ => bail!("Unknown mouse button"),
                };
                if boolean(msg, "down")? {
                    send(&[mouse(press, 0, 0, 0)])?;
                    self.buttons.insert(lift);
                } else if self.buttons.contains(&lift) {
                    send(&[mouse(lift, 0, 0, 0)])?;
                    self.buttons.remove(&lift);
                }
            }
            "wheel" => {
                for (name, flags) in [("dx", MOUSEEVENTF_HWHEEL), ("dy", MOUSEEVENTF_WHEEL)] {
                    if msg.get(name).is_some() {
                        let ticks = number(msg, name)?.clamp(-32., 32.);
                        let units = (ticks * WHEEL_DELTA as f64).round() as i32;
                        if units != 0 {
                            send(&[mouse(flags, 0, 0, units)])?;
                        }
                    }
                }
            }
            "key" => {
                let code = browser_key(string(msg, "code")?).context("Unsupported key")?;
                if boolean(msg, "down")? {
                    send(&[key_input(code, true)])?;
                    self.keys.insert(code);
                } else if self.keys.contains(&code) {
                    send(&[key_input(code, false)])?;
                    self.keys.remove(&code);
                }
            }
            "text" => {
                let text = string(msg, "text")?;
                ensure!(
                    text.len() <= 8192 && !text.contains('\0'),
                    "Invalid text or more than 8 KiB"
                );
                if !text.is_empty() {
                    send(&text_input(text))?;
                }
            }
            "release" => self.release(),
            "media" => tap(match string(msg, "action")? {
                "play" => VK_MEDIA_PLAY_PAUSE,
                "prev" => VK_MEDIA_PREV_TRACK,
                "next" => VK_MEDIA_NEXT_TRACK,
                "mute" => VK_VOLUME_MUTE,
                "up" => VK_VOLUME_UP,
                "down" => VK_VOLUME_DOWN,
                _ => bail!("Unknown media action"),
            } | EXT)?,
            "clipboard" => {
                let open = Clipboard::open()?;
                if msg.get("text").is_some() {
                    open.write(string(msg, "text")?)?;
                } else {
                    return Ok(Some(json!({"t":"clipboard", "text":open.read()?})));
                }
            }
            "launch" => launch(string(msg, "app")?)?,
            "brightness" => {
                let n = number(msg, "value")?;
                ensure!((0.0..=100.0).contains(&n), "Brightness must be 0–100");
                brightness(n.round() as u8)?;
            }
            "wake" => {
                // An explicit one-shot reset of the display idle timer. This
                // cannot wake a sleeping PC or guarantee panel/driver recovery.
                ensure!(
                    unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED) } != 0,
                    "Windows declined the display wake request"
                );
                return Ok(Some(json!({"t":"wake"})));
            }
            "dark" => {
                let on = boolean(msg, "on")?;
                ensure!(
                    !on || !self.latency.as_ref().is_some_and(Overlay::running),
                    "End the latency test first"
                );
                if !on {
                    self.curtain = None;
                } else if !self.curtain.as_ref().is_some_and(Overlay::running) {
                    self.curtain = Some(Overlay::start(Panel::Curtain)?);
                }
                return Ok(Some(json!({"t":"dark","on": on})));
            }
            "latency" => {
                match string(msg, "action")? {
                    "begin" => {
                        ensure!(
                            !self.curtain.as_ref().is_some_and(Overlay::running),
                            "Turn off dark mode before testing latency"
                        );
                        self.latency = Some(Overlay::start(Panel::Latency)?);
                    }
                    "toggle" => {
                        let panel = self
                            .latency
                            .as_ref()
                            .filter(|p| p.running())
                            .context("Latency test expired. Start it again.")?;
                        ensure!(
                            unsafe { PostThreadMessageW(panel.tid, TOGGLE, 0, 0) } != 0,
                            "Latency test ended"
                        );
                        // The only meaningful feedback is the captured desktop.
                        return Ok(None);
                    }
                    "end" => self.latency = None,
                    _ => bail!("Unknown latency action"),
                }
                return Ok(Some(json!({"t":"latency","active":self.latency.is_some()})));
            }
            "system" => {
                let action = string(msg, "action")?;
                ensure!(
                    matches!(action, "lock" | "sleep" | "shutdown" | "restart"),
                    "Unknown system action"
                );
                if action == "lock" {
                    ensure!(msg["confirm"] == true, "Confirm lock first");
                } else if let Some(prompt) = confirmation(&mut self.pending, action, msg)? {
                    return Ok(Some(prompt));
                }
                self.curtain = None;
                self.latency = None;
                self.release();
                self.pending = None;
                ensure!(self.is_unlocked(), "Windows session changed");
                power(action)?;
            }
            _ => bail!("Unknown control"),
        }
        Ok(None)
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        self.curtain = None;
        self.latency = None;
        if ordinary_desktop() {
            self.release();
        }
    }
}

fn ordinary_desktop() -> bool {
    // A disconnected session can still return a handle to "Default". Only
    // accept the laptop's current console and never switch its input desktop.
    unsafe {
        let mut session = 0;
        if ProcessIdToSessionId(GetCurrentProcessId(), &mut session) == 0
            || session == 0
            || session != WTSGetActiveConsoleSessionId()
        {
            return false;
        }
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return false;
        }
        let mut buf = [0_u16; 64];
        let ok = GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            null_mut(),
        );
        CloseDesktop(desktop);
        ok != 0
            && buf
                .iter()
                .copied()
                .take_while(|&c| c != 0)
                .eq("Default".encode_utf16())
    }
}

fn string<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .with_context(|| format!("Expected string for {name}"))
}
fn boolean(v: &Value, name: &str) -> Result<bool> {
    v[name]
        .as_bool()
        .with_context(|| format!("Expected boolean for {name}"))
}
fn number(v: &Value, name: &str) -> Result<f64> {
    v[name]
        .as_f64()
        .filter(|n| n.is_finite())
        .with_context(|| format!("Invalid {name}"))
}
fn absolute(n: f64) -> Result<i32> {
    ensure!((0.0..=1.0).contains(&n), "Point outside display");
    Ok((n * 65535.).round() as i32)
}
fn accumulate(fraction: &mut f64, n: f64) -> i32 {
    let total = *fraction + n;
    *fraction = total.fract();
    total.trunc() as i32
}

fn send(events: &[INPUT]) -> Result<()> {
    let n = unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    ensure!(
        n as usize == events.len(),
        "Windows blocked input. An elevated window may be active."
    );
    Ok(())
}
fn mouse(flags: u32, dx: i32, dy: i32, wheel: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                dwFlags: flags,
                mouseData: wheel as u32,
                ..Default::default()
            },
        },
    }
}
fn key(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
const EXT: u16 = 0x100;
fn key_input(code: u16, down: bool) -> INPUT {
    let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
    if code & EXT != 0 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let vk = code & 0xff;
    key(
        vk,
        unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_VSC) } as u16,
        flags,
    )
}
fn tap(code: u16) -> Result<()> {
    send(&[key_input(code, true), key_input(code, false)])
}
fn text_input(text: &str) -> Vec<INPUT> {
    // Keep surrogate pairs and combining sequences intact, independent of the
    // active Windows keyboard layout. A newline is one Return key event.
    let mut out = Vec::new();
    for c in text.replace("\r\n", "\n").encode_utf16() {
        if matches!(c, 10 | 13 | 9) {
            let vk = if c == 9 { VK_TAB } else { VK_RETURN };
            out.extend([key_input(vk, true), key_input(vk, false)]);
        } else {
            out.extend([
                key(0, c, KEYEVENTF_UNICODE),
                key(0, c, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
            ]);
        }
    }
    out
}
fn browser_key(code: &str) -> Option<u16> {
    match code.as_bytes() {
        [b'K', b'e', b'y', v @ b'A'..=b'Z'] | [b'D', b'i', b'g', b'i', b't', v @ b'0'..=b'9'] => {
            return Some(*v as u16)
        }
        [b'N', b'u', b'm', b'p', b'a', b'd', v @ b'0'..=b'9'] => {
            return Some(VK_NUMPAD0 + (v - b'0') as u16)
        }
        _ => {}
    }
    if let Some(n) = code
        .strip_prefix('F')
        .and_then(|x| x.parse::<u16>().ok())
        .filter(|n| (1..=24).contains(n))
    {
        return Some(VK_F1 + n - 1);
    }
    Some(match code {
        "ControlLeft" | "Control" => VK_LCONTROL,
        "ControlRight" => VK_RCONTROL | EXT,
        "AltLeft" | "Alt" => VK_LMENU,
        "AltRight" => VK_RMENU | EXT,
        "ShiftLeft" | "Shift" => VK_LSHIFT,
        "ShiftRight" => VK_RSHIFT,
        "MetaLeft" | "Meta" => VK_LWIN | EXT,
        "MetaRight" => VK_RWIN | EXT,
        "CapsLock" => VK_CAPITAL,
        "ContextMenu" => VK_APPS | EXT,
        "Enter" => VK_RETURN,
        "Escape" => VK_ESCAPE,
        "Backspace" => VK_BACK,
        "Tab" => VK_TAB,
        "Space" => VK_SPACE,
        "Delete" => VK_DELETE | EXT,
        "Home" => VK_HOME | EXT,
        "End" => VK_END | EXT,
        "Insert" => VK_INSERT | EXT,
        "PageUp" => VK_PRIOR | EXT,
        "PageDown" => VK_NEXT | EXT,
        "ArrowLeft" => VK_LEFT | EXT,
        "ArrowRight" => VK_RIGHT | EXT,
        "ArrowUp" => VK_UP | EXT,
        "ArrowDown" => VK_DOWN | EXT,
        "Backquote" => VK_OEM_3,
        "Minus" => VK_OEM_MINUS,
        "Equal" => VK_OEM_PLUS,
        "BracketLeft" => VK_OEM_4,
        "BracketRight" => VK_OEM_6,
        "Backslash" => VK_OEM_5,
        "Semicolon" => VK_OEM_1,
        "Quote" => VK_OEM_7,
        "Comma" => VK_OEM_COMMA,
        "Period" => VK_OEM_PERIOD,
        "Slash" => VK_OEM_2,
        "IntlBackslash" => VK_OEM_102,
        "NumpadEnter" => VK_RETURN | EXT,
        "NumpadDivide" => VK_DIVIDE | EXT,
        "NumpadMultiply" => VK_MULTIPLY,
        "NumpadAdd" => VK_ADD,
        "NumpadSubtract" => VK_SUBTRACT,
        "NumpadDecimal" => VK_DECIMAL,
        "NumLock" => VK_NUMLOCK | EXT,
        "PrintScreen" => VK_SNAPSHOT | EXT,
        "Pause" => VK_PAUSE,
        "ScrollLock" => VK_SCROLL,
        _ => return None,
    })
}

/// The two phases must use the same authenticated session, action and token.
/// Consume a token even on a failed confirmation, so it cannot be replayed.
struct Confirmation {
    action: String,
    nonce: String,
    expires: Instant,
}

fn confirmation(
    pending: &mut Option<Confirmation>,
    action: &str,
    msg: &Value,
) -> Result<Option<Value>> {
    if msg["confirm"] == true {
        let prompt = pending.take().context("Request confirmation first")?;
        ensure!(
            prompt.action == action
                && prompt.expires > Instant::now()
                && msg["nonce"].as_str() == Some(&prompt.nonce),
            "Confirmation expired or mismatched"
        );
        return Ok(None);
    }
    let mut random = [0u8; 16];
    let status = unsafe {
        BCryptGenRandom(
            null_mut(),
            random.as_mut_ptr(),
            16,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    ensure!(status == 0, "Could not prepare confirmation");
    let nonce = format!("{:032x}", u128::from_le_bytes(random));
    let reply = json!({"t":"confirm", "action":action, "nonce":nonce});
    *pending = Some(Confirmation {
        action: action.into(),
        nonce,
        expires: Instant::now() + Duration::from_secs(15),
    });
    Ok(Some(reply))
}

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn power(action: &str) -> Result<()> {
    unsafe {
        if action == "lock" {
            ensure!(LockWorkStation() != 0, "Windows refused to lock");
            return Ok(());
        }
        // The standard shutdown API requires this existing user right to
        // be enabled for the call. Never elevate, force applications closed,
        // or suppress wake events. Restore the previous state afterwards.
        let mut token = null_mut();
        ensure!(
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                &mut token
            ) != 0,
            "No access to user power settings"
        );
        let user = OwnedHandle(token);
        let mut change = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            ..Default::default()
        };
        ensure!(
            LookupPrivilegeValueW(null(), SE_SHUTDOWN_NAME, &mut change.Privileges[0].Luid) != 0,
            "Power unavailable"
        );
        change.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let mut previous = TOKEN_PRIVILEGES::default();
        let mut n = 0;
        ensure!(
            AdjustTokenPrivileges(
                user.0,
                0,
                &change,
                size_of_val(&previous) as u32,
                &mut previous,
                &mut n
            ) != 0
                && GetLastError() == ERROR_SUCCESS,
            "Power operation not permitted by Windows"
        );
        let ok = match action {
            "sleep" => SetSuspendState(false, false, false),
            "restart" => ExitWindowsEx(EWX_REBOOT, SHTDN_REASON_FLAG_PLANNED) != 0,
            "shutdown" => ExitWindowsEx(EWX_POWEROFF, SHTDN_REASON_FLAG_PLANNED) != 0,
            _ => false,
        };
        AdjustTokenPrivileges(user.0, 0, &previous, 0, null_mut(), null_mut());
        ensure!(ok, "Windows refused the power operation");
    }
    Ok(())
}

fn launch(app: &str) -> Result<()> {
    if app == "browser" {
        return tap(VK_BROWSER_HOME | EXT);
    }
    let mut dir = [0u16; 1024];
    let n = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    ensure!((1..dir.len()).contains(&n), "Windows directory unavailable");
    let system = PathBuf::from(OsString::from_wide(&dir[..n]));
    let executable = match app {
        "notepad" => system.join("notepad.exe"),
        "calculator" => system.join("calc.exe"),
        "explorer" => system
            .parent()
            .context("No Windows path")?
            .join("explorer.exe"),
        _ => bail!("Unsupported app"),
    };
    // User documents must outlive the streaming job. Only the fixed desktop
    // apps above use this flag. Never pass them the worker's control pipes.
    Command::new(executable)
        .current_dir(system)
        .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Windows could not launch this app")?;
    Ok(())
}

/// Limit transfers to an explicit, bounded text action. A temporary message
/// window is required for EmptyClipboard to assign ownership before a write.
const TEXT_FORMAT: u32 = 13; // CF_UNICODETEXT
const MAX_CLIP: usize = 8192;
struct Clipboard(HWND);
impl Clipboard {
    fn open() -> Result<Self> {
        unsafe {
            let window = CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            );
            ensure!(!window.is_null(), "Clipboard unavailable");
            if OpenClipboard(window) == 0 {
                DestroyWindow(window);
                bail!("Clipboard busy. Try again.");
            }
            Ok(Self(window))
        }
    }
    fn read(&self) -> Result<String> {
        unsafe {
            let mem = GetClipboardData(TEXT_FORMAT);
            ensure!(!mem.is_null(), "No text on the Windows clipboard");
            let count = (GlobalSize(mem) / 2).min(MAX_CLIP + 1);
            let buf = GlobalLock(mem) as *const u16;
            ensure!(!buf.is_null(), "Cannot read clipboard text");
            let units = std::slice::from_raw_parts(buf, count);
            let text = units
                .iter()
                .position(|v| *v == 0)
                .map(|n| String::from_utf16_lossy(&units[..n]));
            GlobalUnlock(mem);
            let text = text.context("Clipboard text is too large")?;
            ensure!(text.len() <= MAX_CLIP, "Clipboard text is too large");
            Ok(text)
        }
    }
    fn write(&self, text: &str) -> Result<()> {
        ensure!(
            text.len() <= MAX_CLIP && !text.contains('\0'),
            "Invalid clipboard text or more than 8 KiB"
        );
        let data: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let mem = GlobalAlloc(GMEM_MOVEABLE, size_of_val(data.as_slice()));
            ensure!(!mem.is_null(), "Cannot allocate clipboard memory");
            let buf = GlobalLock(mem) as *mut u16;
            if buf.is_null() {
                GlobalFree(mem);
                bail!("Cannot access clipboard memory");
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
            GlobalUnlock(mem);
            if EmptyClipboard() == 0 || SetClipboardData(TEXT_FORMAT, mem).is_null() {
                GlobalFree(mem);
                bail!("Cannot update clipboard");
            }
        }
        Ok(())
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
            DestroyWindow(self.0);
        }
    }
}

/// Panel driver support varies. Touch only the active power source and
/// never substitute a system-wide brightness or power-plan change.
fn brightness(requested: u8) -> Result<()> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    unsafe {
        let mut adapter = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let primary = (0..32).any(|i| {
            EnumDisplayDevicesW(null(), i, &mut adapter, 0) != 0
                && adapter.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0
        });
        ensure!(primary, "No primary display");
        let mut panel = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        ensure!(
            EnumDisplayDevicesW(
                adapter.DeviceName.as_ptr(),
                0,
                &mut panel,
                EDD_GET_DEVICE_INTERFACE_NAME
            ) != 0,
            "No laptop brightness interface"
        );
        let handle = CreateFileW(
            panel.DeviceID.as_ptr(),
            FILE_GENERIC_READ | FILE_GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        ensure!(
            handle != INVALID_HANDLE_VALUE,
            "No access to laptop brightness"
        );
        let display = OwnedHandle(handle);
        let mut levels = [0u8; 256];
        let mut count = 0;
        ensure!(
            DeviceIoControl(
                display.0,
                IOCTL_VIDEO_QUERY_SUPPORTED_BRIGHTNESS,
                null(),
                0,
                levels.as_mut_ptr().cast(),
                levels.len() as u32,
                &mut count,
                null_mut()
            ) != 0,
            "Brightness unavailable on this display"
        );
        let value = *levels
            .iter()
            .take(count as usize)
            .filter(|&&v| v <= 100)
            .min_by_key(|&&v| requested.abs_diff(v))
            .context("No supported brightness levels")?;
        let mut supply = SYSTEM_POWER_STATUS::default();
        ensure!(
            GetSystemPowerStatus(&mut supply) != 0 && supply.ACLineStatus <= 1,
            "Power source unknown"
        );
        let policy = if supply.ACLineStatus == 1 {
            DISPLAYPOLICY_AC
        } else {
            DISPLAYPOLICY_DC
        };
        let change = DISPLAY_BRIGHTNESS {
            ucACBrightness: value,
            ucDCBrightness: value,
            ucDisplayPolicy: policy as u8,
        };
        ensure!(
            DeviceIoControl(
                display.0,
                IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
                std::ptr::from_ref(&change).cast(),
                size_of_val(&change) as u32,
                null_mut(),
                0,
                &mut count,
                null_mut()
            ) != 0,
            "Brightness change refused"
        );
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Curtain,
    Latency,
}
const TOGGLE: u32 = WM_APP + 24;

/// The black curtain visually dims the laptop, without physical power-off.
/// The optional test patch is visible to both user and capture. A missing
/// heartbeat, session switch or disconnect automatically removes either.
struct Overlay {
    heartbeat: Arc<AtomicBool>,
    tid: u32,
    worker: JoinHandle<()>,
}

impl Overlay {
    fn running(&self) -> bool {
        !self.worker.is_finished()
    }

    fn start(kind: Panel) -> Result<Self> {
        let heartbeat = Arc::new(AtomicBool::new(true));
        let alive = heartbeat.clone();
        let (tx, rx) = sync_channel(1);
        let worker = thread::Builder::new().name("panel".into()).spawn(move || {
            let started = Instant::now();
            let window = match panel_window(kind) {
                Ok(w) => w,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            unsafe {
                if tx.send(Ok(GetCurrentThreadId())).is_err() {
                    return;
                }
                ShowWindow(window.0, SW_SHOWNOACTIVATE);
                UpdateWindow(window.0);
                let mut msg = MSG::default();
                let mut missed = 0;
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    if kind == Panel::Latency {
                        if started.elapsed() >= Duration::from_secs(90) {
                            break;
                        }
                        if msg.message == TOGGLE {
                            let old = GetWindowLongPtrW(window.0, GWLP_USERDATA);
                            SetWindowLongPtrW(window.0, GWLP_USERDATA, old ^ 1);
                            InvalidateRect(window.0, null(), 0);
                            UpdateWindow(window.0);
                            continue;
                        }
                    }
                    if matches!(msg.message, WM_DISPLAYCHANGE | WM_CLOSE | WM_ENDSESSION) {
                        break;
                    }
                    if msg.message == WM_TIMER {
                        if alive.swap(false, Ordering::AcqRel) {
                            missed = 0;
                        } else {
                            missed += 1;
                        }
                        if missed >= 3 || !ordinary_desktop() {
                            break;
                        }
                    }
                    DispatchMessageW(&msg);
                }
            }
        })?;
        let tid = rx
            .recv_timeout(Duration::from_secs(2))
            .context("Panel unavailable")??;
        Ok(Self {
            heartbeat,
            tid,
            worker,
        })
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        self.heartbeat.store(false, Ordering::Release);
        if !self.worker.is_finished() {
            unsafe {
                PostThreadMessageW(self.tid, WM_QUIT, 0, 0);
            }
        }
    }
}
struct PanelWindow(HWND);
impl Drop for PanelWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}
// Simple GDI paint in the laptop compositor. Never draw the response locally
// in the phone UI, or the measurement would omit both encoding and playback.
unsafe extern "system" fn patch_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != WM_PAINT {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let mut paint = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut paint);
    if !dc.is_null() {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        FillRect(dc, &rect, GetStockObject(WHITE_BRUSH));
        InflateRect(&mut rect, -5, -5);
        let lime = GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0;
        SetDCBrushColor(dc, if lime { 0x0028ffc3 } else { 0x00501520 });
        FillRect(dc, &rect, GetStockObject(DC_BRUSH));
        EndPaint(hwnd, &paint);
    }
    0
}

fn panel_window(kind: Panel) -> Result<PanelWindow> {
    unsafe {
        let patch = kind == Panel::Latency;
        let class = WNDCLASSW {
            lpszClassName: if patch {
                w!("LumaDeskLatency")
            } else {
                w!("LumaDeskLocalCurtain")
            },
            lpfnWndProc: if patch {
                Some(patch_proc)
            } else {
                Some(DefWindowProcW)
            },
            hInstance: GetModuleHandleW(null()),
            hbrBackground: GetStockObject(BLACK_BRUSH),
            ..Default::default()
        };
        ensure!(
            RegisterClassW(&class) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS,
            "Cannot register overlay"
        );
        let style =
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT;
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (x, y, width, height) = if patch {
            (w * 2 / 5, h / 5, w / 5, h * 4 / 25)
        } else {
            (0, 0, w, h)
        };
        let hwnd = CreateWindowExW(
            style,
            class.lpszClassName,
            if patch {
                w!("Luma Desk · latency test")
            } else {
                w!("Luma Desk · dark panel")
            },
            WS_POPUP,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        );
        ensure!(!hwnd.is_null(), "Cannot create overlay");
        let window = PanelWindow(hwnd);
        ensure!(
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) != 0,
            "Cannot display overlay"
        );
        ensure!(
            SetTimer(hwnd, 1, 2000, None) != 0,
            "Cannot start overlay safety timer"
        );
        if patch {
            return Ok(window);
        }
        ensure!(
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0,
            "Cannot exclude dark panel from capture"
        );
        let mut affinity = 0;
        ensure!(
            GetWindowDisplayAffinity(hwnd, &mut affinity) != 0
                && affinity == WDA_EXCLUDEFROMCAPTURE,
            "This Windows version cannot exclude dark mode from capture"
        );
        Ok(window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_unicode_are_encoded_without_sending() {
        assert_eq!(browser_key("KeyZ"), Some(90));
        assert_eq!(browser_key("F24"), Some(VK_F24));
        assert_eq!(browser_key("F25"), None);
        assert_eq!(browser_key("ControlRight"), Some(VK_RCONTROL | EXT));
        assert_eq!(browser_key("Numpad9"), Some(VK_NUMPAD9));
        assert_eq!(browser_key("0x40"), None);
        let text = "বাংলা 🟢";
        let events = text_input(text);
        let mut units = vec![];
        for pair in events.as_chunks::<2>().0 {
            unsafe {
                units.push(pair[0].Anonymous.ki.wScan);
                assert_eq!(pair[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
                assert_eq!(
                    pair[1].Anonymous.ki.dwFlags,
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                );
            }
        }
        assert_eq!(String::from_utf16(&units).unwrap(), text);
    }

    #[test]
    fn pointer_scaling_and_subpixel_motion() {
        assert_eq!(absolute(0.).unwrap(), 0);
        assert_eq!(absolute(1.).unwrap(), 65535);
        assert!(absolute(f64::NAN).is_err());
        assert!(absolute(-0.01).is_err());
        let mut rem = 0.;
        assert_eq!(accumulate(&mut rem, 0.5), 0);
        assert_eq!(accumulate(&mut rem, 0.5), 1);
        assert_eq!(accumulate(&mut rem, -1.8), -1);
        assert_eq!(accumulate(&mut rem, -0.5), -1);
    }

    #[test]
    fn confirmations_expire_and_are_bound_to_one_action() {
        let mut state = None;
        let prompt = confirmation(&mut state, "shutdown", &json!({}))
            .unwrap()
            .unwrap();
        let accepted = json!({"confirm":true,"nonce":prompt["nonce"]});
        assert!(confirmation(&mut state, "restart", &accepted).is_err());
        assert!(confirmation(&mut state, "shutdown", &accepted).is_err());
        let prompt = confirmation(&mut state, "sleep", &json!({}))
            .unwrap()
            .unwrap();
        let accepted = json!({"confirm":true,"nonce":prompt["nonce"]});
        assert!(confirmation(&mut state, "sleep", &accepted)
            .unwrap()
            .is_none());
        assert!(confirmation(&mut state, "sleep", &accepted).is_err());
        let prompt = confirmation(&mut state, "sleep", &json!({}))
            .unwrap()
            .unwrap();
        state.as_mut().unwrap().expires = Instant::now();
        assert!(confirmation(
            &mut state,
            "sleep",
            &json!({"confirm":true,"nonce":prompt["nonce"]})
        )
        .is_err());
    }
}
