//! One native contact per worker. Remember only pixels Windows accepted.
use super::{framing, number, ordinary_desktop, string, Target};
use anyhow::{bail, ensure, Result};
use serde_json::Value;
use std::{thread, time::Duration};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_NOT_READY, POINT},
    UI::{Input::Pointer::*, WindowsAndMessaging::PT_TOUCH},
};

type Pixel = (i32, i32);
const DOWN: u32 = POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
const UPDATE: u32 = POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
const UP: u32 = POINTER_FLAG_UP;
const CANCEL: u32 = POINTER_FLAG_CANCELED | UP;
const UNAVAILABLE: &str = "Windows could not send touch input. Switch to Pad to use the mouse.";

#[derive(Default)]
struct Contact(Option<Pixel>);

impl Contact {
    fn cancel(&mut self, mut emit: impl FnMut(u32, Pixel) -> Result<()>) -> Result<()> {
        if let Some(last) = self.0 {
            emit(CANCEL, last)?;
            self.0 = None;
        }
        Ok(())
    }

    fn apply(
        &mut self,
        phase: &str,
        at: Pixel,
        mut emit: impl FnMut(u32, Pixel) -> Result<()>,
    ) -> Result<()> {
        match phase {
            "down" => {
                self.cancel(&mut emit)?;
                emit(DOWN, at)?;
                self.0 = Some(at);
            }
            "move" | "up" => {
                let Some(last) = self.0 else { return Ok(()) };
                // Stationary updates keep a hold alive. UP must use the
                // last injected pixel, including a move observed only at lift.
                if phase == "move" || last != at {
                    emit(UPDATE, at)?;
                    self.0 = Some(at);
                }
                if phase == "up" {
                    emit(UP, at)?;
                    self.0 = None;
                }
            }
            _ => bail!("Unknown touch action"),
        }
        Ok(())
    }
}

fn pixel(value: f64, extent: i32) -> Result<i32> {
    ensure!(
        extent > 0 && (0.0..=1.0).contains(&value),
        "Touch outside the display"
    );
    Ok(((value * f64::from(extent)) as i32).min(extent - 1))
}

#[derive(Default)]
pub(super) struct Touch {
    initialized: bool,
    contact: Contact,
}

impl Touch {
    pub(super) fn cancel(&mut self) -> Result<()> {
        let cancel = |flags, at| inject(flags, at, None);
        if self.contact.cancel(cancel).is_err() {
            // Retry once at the last accepted pixel. A display change can
            // already have cleared the OS contact. Do not block Pad forever.
            return std::mem::take(&mut self.contact).cancel(cancel);
        }
        Ok(())
    }

    pub(super) fn handle(&mut self, msg: &Value, target: Option<Target>) -> Result<()> {
        let phase = string(msg, "phase")?;
        match phase {
            "cancel" => return self.cancel(),
            "move" | "up" if self.contact.0.is_none() => return Ok(()),
            "down" | "move" | "up" => {}
            _ => bail!("Unknown touch action"),
        }
        let (mut x, mut y) = (number(msg, "x")?, number(msg, "y")?);
        if let Some(window) = target {
            (x, y) = window.bounds()?.map_point(x, y)?;
        }
        let (w, h) = framing::desktop();
        let at = (pixel(x, w)?, pixel(y, h)?);
        if !self.initialized {
            ensure!(
                unsafe { InitializeTouchInjection(1, TOUCH_FEEDBACK_NONE) } != 0,
                "{UNAVAILABLE}"
            );
            self.initialized = true;
        }
        self.contact
            .apply(phase, at, |flags, p| inject(flags, p, target))
    }
}

fn inject(flags: u32, (x, y): Pixel, target: Option<Target>) -> Result<()> {
    let pt = POINT { x, y };
    let frame = POINTER_TOUCH_INFO {
        pointerInfo: POINTER_INFO {
            pointerType: PT_TOUCH,
            pointerId: 1,
            pointerFlags: flags,
            ptPixelLocation: pt,
            ..Default::default()
        },
        ..Default::default()
    };
    // Windows assigns timestamps. Calls in the same 0.1 ms interval can
    // return ERROR_NOT_READY and require a retry of exactly the same frame.
    for attempt in 0..3 {
        if attempt > 0 {
            thread::sleep(Duration::from_micros(150));
        }
        ensure!(ordinary_desktop(), "Unlock Windows locally first");
        if flags != CANCEL {
            if let Some(window) = target {
                window.accepts_touch(pt)?;
            }
        }
        if unsafe { InjectTouchInput(1, &frame) } != 0 {
            return Ok(());
        }
        if unsafe { GetLastError() } != ERROR_NOT_READY {
            break;
        }
    }
    bail!("{UNAVAILABLE}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stationary_and_final_updates_precede_lift() {
        let mut contact = Contact::default();
        let mut frames = vec![];
        let mut record = |flags, at| {
            frames.push((flags, at));
            Ok(())
        };
        let (a, b) = ((30, 70), (80, 95));
        contact.apply("down", a, &mut record).unwrap();
        contact.apply("move", a, &mut record).unwrap();
        contact.apply("up", b, &mut record).unwrap();
        contact.apply("up", b, &mut record).unwrap();
        assert_eq!(frames, [(DOWN, a), (UPDATE, a), (UPDATE, b), (UP, b)]);
    }

    #[test]
    fn failed_move_cancels_at_last_accepted_pixel_without_click() {
        let mut contact = Contact::default();
        let mut frames = vec![];
        let mut record = |flags, at| {
            ensure!(at != (99, 99), "target changed");
            frames.push((flags, at));
            Ok(())
        };
        let a = (10, 20);
        contact.apply("down", a, &mut record).unwrap();
        assert!(contact.apply("up", (99, 99), &mut record).is_err());
        contact.cancel(&mut record).unwrap();
        contact.cancel(&mut record).unwrap();
        contact.apply("move", a, &mut record).unwrap();
        contact.apply("up", a, &mut record).unwrap();
        assert_eq!(
            frames,
            [(DOWN, a), (POINTER_FLAG_CANCELED | POINTER_FLAG_UP, a)]
        );
    }

    #[test]
    fn overlapping_contact_cancels_before_a_new_down() {
        let mut contact = Contact::default();
        let mut frames = vec![];
        let mut record = |flags, at| {
            frames.push((flags, at));
            Ok(())
        };
        let (a, b) = ((0, 0), (8, 12));
        contact.apply("down", a, &mut record).unwrap();
        contact.apply("down", b, &mut record).unwrap();
        contact.cancel(&mut record).unwrap();
        assert_eq!(frames, [(DOWN, a), (CANCEL, a), (DOWN, b), (CANCEL, b)]);
    }

    #[test]
    fn transient_cancel_failure_can_be_retried_by_cleanup() {
        let mut contact = Contact::default();
        contact.apply("down", (14, 81), |_, _| Ok(())).unwrap();
        assert!(contact.cancel(|_, _| bail!("busy")).is_err());
        let mut frames = vec![];
        contact
            .cancel(|flags, at| {
                frames.push((flags, at));
                Ok(())
            })
            .unwrap();
        assert_eq!(frames, [(CANCEL, (14, 81))]);
    }

    #[test]
    fn pixel_mapping_stays_on_primary_display() {
        assert_eq!(pixel(0.0, 1920).unwrap(), 0);
        assert_eq!(pixel(0.5, 1920).unwrap(), 960);
        assert_eq!(pixel(1.0, 1920).unwrap(), 1919);
        assert!(pixel(-0.1, 1080).is_err());
        assert!(pixel(f64::NAN, 1080).is_err());
        assert!(pixel(0.5, 0).is_err());
    }
}
