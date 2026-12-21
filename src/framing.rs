//! Resolve only the active window locally. A phone cannot supply an HWND,
//! executable, title pattern or capture command.
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

#[derive(Clone, Copy)]
pub struct Target {
    pub handle: usize,
    pid: u32,
    tid: u32,
}

impl Target {
    pub fn foreground() -> Result<Self> {
        unsafe {
            let window = GetForegroundWindow();
            ensure!(
                !window.is_null() && window != GetDesktopWindow() && window != GetShellWindow(),
                "Select a visible application first"
            );
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(window, &mut pid);
            ensure!(pid != 0 && tid != 0, "Window no longer available");
            let this = Self {
                handle: window as usize,
                pid,
                tid,
            };
            this.bounds()?;
            Ok(this)
        }
    }

    pub fn bounds(self) -> Result<Bounds> {
        unsafe {
            let window = self.handle as HWND;
            let mut pid = 0;
            let mut rect = RECT::default();
            ensure!(
                GetWindowThreadProcessId(window, &mut pid) == self.tid
                    && pid == self.pid
                    && IsWindowVisible(window) != 0
                    && IsIconic(window) == 0
                    && GetWindowRect(window, &mut rect) != 0,
                "Window closed or minimized"
            );
            let (width, height) = desktop();
            Bounds::new(rect, width, height)
        }
    }

    pub fn accepts_touch(self, point: POINT) -> Result<()> {
        self.accepts_input(false)?;
        // Touch targets its own screen pixel, independently of the cursor.
        ensure!(
            unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) } == self.handle as HWND,
            "Touch inside the visible window"
        );
        Ok(())
    }

    pub fn accepts_input(self, pointer: bool) -> Result<()> {
        self.bounds()?;
        unsafe {
            let window = self.handle as HWND;
            ensure!(
                GetForegroundWindow() == window,
                "Window lost focus. Show desktop to switch apps."
            );
            if pointer {
                let mut pt = POINT::default();
                ensure!(
                    GetCursorPos(&mut pt) != 0
                        && GetAncestor(WindowFromPoint(pt), GA_ROOT) == window,
                    "Move the pointer onto the visible window first"
                );
            }
        }
        Ok(())
    }
}

pub(crate) fn desktop() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

pub fn cursor() -> Option<Value> {
    let (w, h) = desktop();
    let mut pt = POINT::default();
    if w < 2 || h < 2 || unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }
    Some(
        json!({"t":"cursor","x":pt.x.clamp(0,w-1) as f64 / (w-1) as f64,
        "y":pt.y.clamp(0,h-1) as f64 / (h-1) as f64}),
    )
}

pub struct Bounds {
    r: RECT,
    width: i32,
    height: i32,
}
impl Bounds {
    fn new(r: RECT, width: i32, height: i32) -> Result<Self> {
        ensure!(
            width > 1
                && height > 1
                && r.right.min(width) - r.left.clamp(0, width) >= 16
                && r.bottom.min(height) - r.top.clamp(0, height) >= 16,
            "Choose a window on the primary display"
        );
        Ok(Self { r, width, height })
    }
    pub fn focus(self) -> Value {
        let r = self.r;
        let (left, top) = (r.left.max(0), r.top.max(0));
        json!({"t":"windowRect","x": left as f64/self.width as f64,"y":top as f64/self.height as f64,
            "w":(r.right.min(self.width)-left) as f64/self.width as f64,
            "h":(r.bottom.min(self.height)-top) as f64/self.height as f64})
    }
    pub fn map_point(self, x: f64, y: f64) -> Result<(f64, f64)> {
        // gfxcapture scales the full window into the centered 16:10 canvas.
        let r = self.r;
        let (w, h) = (
            r.right as f64 - r.left as f64,
            r.bottom as f64 - r.top as f64,
        );
        let factor = (1.6 / w).min(1.0 / h);
        let dx = (x - 0.5) * 1.6 / factor + w * 0.5;
        let dy = (y - 0.5) / factor + h * 0.5;
        ensure!(
            (0.0..w).contains(&dx) && (0.0..h).contains(&dy),
            "Tap inside the window"
        );
        let x = (r.left as f64 + dx) / self.width as f64;
        let y = (r.top as f64 + dy) / self.height as f64;
        ensure!(
            (0.0..1.).contains(&x) && (0.0..1.).contains(&y),
            "This part of the window is off screen"
        );
        Ok((x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zoom_clips_maximized_borders() {
        let r = RECT {
            left: -8,
            top: -8,
            right: 1928,
            bottom: 1208,
        };
        let view = Bounds::new(r, 1920, 1200).unwrap().focus();
        assert_eq!(view, json!({"t":"windowRect","x":0.,"y":0.,"w":1.,"h":1.}));
        assert!(Bounds::new(
            RECT {
                left: 2100,
                right: 2400,
                ..r
            },
            1920,
            1200
        )
        .is_err());
    }
    #[test]
    fn window_input_accounts_for_letterboxing() {
        let window = || {
            Bounds::new(
                RECT {
                    left: 500,
                    top: 300,
                    right: 900,
                    bottom: 1100,
                },
                2000,
                1250,
            )
            .unwrap()
        };
        assert_eq!(window().map_point(0.5, 0.5).unwrap(), (0.35, 0.56));
        assert!(window().map_point(0.01, 0.4).is_err());
        let wide = || {
            Bounds::new(
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 480,
                },
                1920,
                1200,
            )
            .unwrap()
        };
        assert!(wide().map_point(0.4, 0.9).is_err());
        assert_eq!(wide().map_point(0.5, 0.5).unwrap(), (0.5, 0.2));
    }
}
