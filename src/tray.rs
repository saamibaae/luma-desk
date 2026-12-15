use crate::{app::App, ADMIN};
use anyhow::{ensure, Result};
use std::{
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicIsize, Ordering},
        Arc, OnceLock,
    },
    thread,
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::*,
        NetworkManagement::IpHelper::*,
        Networking::WinSock::AF_INET,
        System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::*},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};
static HANDLE_WND: AtomicIsize = AtomicIsize::new(0);
static APP: OnceLock<Arc<App>> = OnceLock::new();
const ICON: u32 = WM_APP + 3;
const CHANGE: u32 = WM_APP + 4;
const NETWORK: u32 = WM_APP + 5;
const CLASS: windows_sys::core::PCWSTR = w!("LumaDeskTrayWindow");
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn error(s: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(s).as_ptr(),
            w!("Luma Desk"),
            MB_ICONERROR | MB_OK,
        );
    }
}
pub fn existing() -> bool {
    unsafe {
        let w = FindWindowW(CLASS, null());
        if !w.is_null() {
            PostMessageW(w, WM_COMMAND, 1, 0);
            return true;
        }
        false
    }
}
pub fn status(online: bool, active: bool) {
    let h = HANDLE_WND.load(Ordering::Relaxed) as HWND;
    if !h.is_null() {
        unsafe {
            PostMessageW(h, CHANGE, if active { 2 } else { online as usize }, 0);
        }
    }
}
pub fn dashboard(secret: &str) -> String {
    format!("http://127.0.0.1:{ADMIN}/#{secret}")
}
unsafe fn show() {
    let url = wide(&dashboard(&APP.get().unwrap().secret));
    ShellExecuteW(
        null_mut(),
        w!("open"),
        url.as_ptr(),
        null(),
        null(),
        SW_SHOWNORMAL,
    );
}
unsafe fn icon(hwnd: HWND, command: u32, state: usize) -> bool {
    let mut d: NOTIFYICONDATAW = std::mem::zeroed();
    d.cbSize = std::mem::size_of_val(&d) as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = ICON;
    d.hIcon = if state == 2 {
        LoadIconW(null_mut(), IDI_WARNING)
    } else {
        LoadIconW(GetModuleHandleW(null()), 101usize as _)
    };
    if d.hIcon.is_null() {
        d.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
    }
    let label = wide(match state {
        2 => "Luma Desk · Phone connected · Ctrl+Alt+F11 to stop",
        1 => "Luma Desk · Ready on local network",
        _ => "Luma Desk · Local settings",
    });
    d.szTip[..label.len()].copy_from_slice(&label);
    Shell_NotifyIconW(command, &d) != 0
}
unsafe extern "system" fn network(
    _: *const std::ffi::c_void,
    row: *const MIB_UNICASTIPADDRESS_ROW,
    change: MIB_NOTIFICATION_TYPE,
) {
    let hwnd = HANDLE_WND.load(Ordering::Relaxed) as HWND;
    if !hwnd.is_null() {
        // Preserve address removal even if DHCP restores the same address
        // before the normal network-change debounce fires.
        let removed = if !row.is_null() && change == MibDeleteInstance {
            (*row).Address.Ipv4.sin_addr.S_un.S_addr as usize
        } else {
            0
        };
        PostMessageW(hwnd, NETWORK, removed, 0);
    }
}
unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(app) = APP.get() else {
        return DefWindowProcW(hwnd, msg, w, l);
    };
    match msg {
        ICON if l as u32 == WM_LBUTTONUP => show(),
        ICON if l as u32 == WM_RBUTTONUP => {
            let menu = CreatePopupMenu();
            AppendMenuW(menu, MF_STRING, 1, w!("Open Luma Desk"));
            AppendMenuW(menu, MF_STRING, 2, w!("Disconnect phone    Ctrl+Alt+F11"));
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, 3, w!("Quit"));
            let mut p = POINT::default();
            GetCursorPos(&mut p);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(menu, TPM_RIGHTBUTTON, p.x, p.y, 0, hwnd, null());
            DestroyMenu(menu);
        }
        WM_COMMAND if w == 1 => show(),
        WM_COMMAND if w == 2 => app.disconnect(),
        WM_COMMAND if w == 3 => {
            DestroyWindow(hwnd);
        }
        WM_HOTKEY => app.disconnect(),
        WM_WTSSESSION_CHANGE
            if w == WTS_SESSION_LOCK as usize
                || w == WTS_SESSION_LOGOFF as usize
                || w == WTS_CONSOLE_DISCONNECT as usize =>
        {
            app.disconnect()
        }
        CHANGE => {
            icon(hwnd, NIM_MODIFY, w);
            if w == 2 {
                SetTimer(hwnd, 2, 1000, None);
            } else {
                KillTimer(hwnd, 2);
            }
        }
        WM_TIMER if w == 3 && crate::lab() => {
            DestroyWindow(hwnd);
        }
        WM_TIMER if w == 2 => {
            if !app.check_worker() {
                KillTimer(hwnd, 2);
            }
        }
        NETWORK | WM_POWERBROADCAST => {
            if msg == NETWORK && w != 0 {
                app.removed_address(std::net::Ipv4Addr::from((w as u32).to_ne_bytes()));
            }
            SetTimer(hwnd, 1, 2500, None);
            return 1;
        }
        WM_TIMER if w == 1 => {
            KillTimer(hwnd, 1);
            let a = app.clone();
            thread::spawn(move || a.refresh());
        }
        WM_DESTROY => {
            app.disconnect();
            icon(hwnd, NIM_DELETE, 0);
            UnregisterHotKey(hwnd, 1);
            WTSUnRegisterSessionNotification(hwnd);
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    0
}
pub fn run(app: Arc<App>, quiet: bool) -> Result<()> {
    unsafe {
        let _ = APP.set(app.clone());
        let instance = GetModuleHandleW(null());
        let mut cls: WNDCLASSW = std::mem::zeroed();
        cls.lpfnWndProc = Some(wnd);
        cls.hInstance = instance;
        cls.lpszClassName = CLASS;
        ensure!(RegisterClassW(&cls) != 0, "Unable to register tray window");
        let h = CreateWindowExW(
            0,
            CLASS,
            w!("Luma Desk"),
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
        ensure!(!h.is_null(), "Cannot initialize tray");
        HANDLE_WND.store(h as isize, Ordering::Relaxed);
        ensure!(
            RegisterHotKey(h, 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_F11 as u32) != 0,
            "Ctrl+Alt+F11 is already reserved. Close the conflicting program and try again."
        );
        ensure!(icon(h, NIM_ADD, 0), "Cannot show tray status");
        ensure!(
            WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION) != 0,
            "Cannot monitor Windows lock"
        );
        let mut notification = null_mut();
        NotifyUnicastIpAddressChange(AF_INET, Some(network), null(), false, &mut notification);
        app.refresh();
        if crate::lab() {
            SetTimer(h, 3, 3000, None);
        }
        if !quiet {
            show()
        }
        let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if taskbar != 0 && msg.message == taskbar {
                icon(h, NIM_ADD, 0);
                app.refresh();
                status(app.online(), app.check_worker());
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !notification.is_null() {
            CancelMibChangeNotify2(notification);
        }
    }
    Ok(())
}
