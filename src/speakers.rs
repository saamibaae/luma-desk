//! Optional temporary mute of the same default render role used by CPAL.
use anyhow::{ensure, Result};
use std::{
    marker::PhantomData,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use windows::{
    core::{implement, Interface, GUID},
    Win32::{
        Foundation::{E_POINTER, S_OK},
        Media::Audio::{
            eConsole, eRender,
            Endpoints::{
                IAudioEndpointVolume, IAudioEndpointVolumeCallback,
                IAudioEndpointVolumeCallback_Impl,
            },
            IMMDeviceEnumerator, MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        },
    },
};

// COM initialization and teardown must balance on the same thread, including S_FALSE.
struct Apartment(PhantomData<Rc<()>>);
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

struct Changes {
    context: GUID,
    external: AtomicBool,
}

#[implement(IAudioEndpointVolumeCallback)]
struct Listener(Arc<Changes>);

impl IAudioEndpointVolumeCallback_Impl for Listener {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        // The notification belongs to Windows and is valid only during this call.
        let data = unsafe { data.as_ref() }.ok_or(E_POINTER)?;
        if data.guidEventContext != self.0.context {
            self.0.external.store(true, Ordering::Release);
        }
        Ok(())
    }
}

trait Endpoint {
    fn muted(&self) -> Result<bool>;
    fn set_mute(&self, on: bool, context: &GUID) -> Result<bool>;
}

impl Endpoint for IAudioEndpointVolume {
    fn muted(&self) -> Result<bool> {
        Ok(unsafe { self.GetMute()? }.as_bool())
    }

    fn set_mute(&self, on: bool, context: &GUID) -> Result<bool> {
        // The projected SetMute erases S_FALSE. Preserve it so a concurrent
        // mute between GetMute and SetMute never gives us ownership.
        let hr = unsafe { (self.vtable().SetMute)(self.as_raw(), on.into(), context) };
        hr.ok()?;
        Ok(hr == S_OK)
    }
}

#[derive(Default)]
struct Ownership(bool);

impl Ownership {
    fn acquire(&mut self, endpoint: &impl Endpoint, changes: &Changes) -> Result<()> {
        if !endpoint.muted()? {
            ensure!(
                !changes.external.load(Ordering::Acquire),
                "Playback settings changed during mute"
            );
            self.0 = endpoint.set_mute(true, &changes.context)?;
        }
        Ok(())
    }

    fn restore(&mut self, endpoint: &impl Endpoint, changes: &Changes) -> Result<()> {
        // An outside change, even an unmute followed by a re-mute, takes priority.
        if std::mem::take(&mut self.0)
            && !changes.external.load(Ordering::Acquire)
            && endpoint.muted()?
            && !changes.external.load(Ordering::Acquire)
        {
            endpoint.set_mute(false, &changes.context)?;
        }
        Ok(())
    }
}

pub struct SpeakerMute {
    endpoint: IAudioEndpointVolume,
    callback: Option<IAudioEndpointVolumeCallback>,
    changes: Arc<Changes>,
    ownership: Ownership,
    // Released last, after all COM interfaces.
    _apartment: Apartment,
}

impl SpeakerMute {
    pub fn acquire() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let apartment = Apartment(PhantomData);
        let endpoint: IAudioEndpointVolume = unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let speaker = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            speaker.Activate(CLSCTX_ALL, None)?
        };
        let changes = Arc::new(Changes {
            context: GUID::new()?,
            external: AtomicBool::new(false),
        });
        let callback: IAudioEndpointVolumeCallback = Listener(changes.clone()).into();
        unsafe { endpoint.RegisterControlChangeNotify(&callback)? };
        let mut guard = Self {
            endpoint,
            callback: Some(callback),
            changes,
            ownership: Ownership::default(),
            _apartment: apartment,
        };
        guard.ownership.acquire(&guard.endpoint, &guard.changes)?;
        Ok(guard)
    }

    pub fn restore(&mut self) -> Result<()> {
        let Some(callback) = self.callback.take() else {
            return Ok(());
        };
        // Always unregister on the original endpoint, including on a device error.
        let restored = self.ownership.restore(&self.endpoint, &self.changes);
        let unregistered = unsafe { self.endpoint.UnregisterControlChangeNotify(&callback) };
        restored?;
        unregistered?;
        Ok(())
    }
}

impl Drop for SpeakerMute {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Default)]
    struct Mock {
        muted: Cell<bool>,
        writes: Cell<usize>,
        concurrent_mute: bool,
    }

    impl Endpoint for Mock {
        fn muted(&self) -> Result<bool> {
            Ok(self.muted.get())
        }

        fn set_mute(&self, on: bool, _: &GUID) -> Result<bool> {
            self.writes.set(self.writes.get() + 1);
            if on && self.concurrent_mute {
                self.muted.set(true);
            }
            Ok(self.muted.replace(on) != on)
        }
    }

    fn changes() -> Arc<Changes> {
        Arc::new(Changes {
            context: GUID::from_u128(1),
            external: AtomicBool::new(false),
        })
    }

    #[test]
    fn own_notification_allows_exactly_one_restore() -> Result<()> {
        let device = Mock::default();
        let changes = changes();
        let mut owner = Ownership::default();
        owner.acquire(&device, &changes)?;
        assert!(device.muted.get());
        let mut data = AUDIO_VOLUME_NOTIFICATION_DATA {
            guidEventContext: changes.context,
            ..Default::default()
        };
        Listener(changes.clone()).OnNotify(&mut data)?;
        owner.restore(&device, &changes)?;
        owner.restore(&device, &changes)?;
        assert!(!device.muted.get());
        assert_eq!(device.writes.get(), 2);
        Ok(())
    }

    #[test]
    fn existing_or_concurrent_mute_is_never_reversed() -> Result<()> {
        for existing in [true, false] {
            let device = Mock {
                muted: Cell::new(existing),
                concurrent_mute: !existing,
                ..Default::default()
            };
            let changes = changes();
            let mut owner = Ownership::default();
            owner.acquire(&device, &changes)?;
            owner.restore(&device, &changes)?;
            assert!(device.muted.get());
            assert_eq!(device.writes.get(), usize::from(!existing));
        }
        Ok(())
    }

    #[test]
    fn manual_change_wins_even_after_remuting() -> Result<()> {
        let device = Mock::default();
        let changes = changes();
        let mut owner = Ownership::default();
        owner.acquire(&device, &changes)?;
        let listener = Listener(changes.clone());
        for muted in [false, true] {
            device.muted.set(muted);
            let mut data = AUDIO_VOLUME_NOTIFICATION_DATA {
                bMuted: muted.into(),
                ..Default::default()
            };
            listener.OnNotify(&mut data)?;
        }
        owner.restore(&device, &changes)?;
        assert!(device.muted.get());
        assert_eq!(device.writes.get(), 1);
        Ok(())
    }
}
