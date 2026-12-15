//! Temporary render-device routing for synchronized playback. The helper owns
//! the rollback independently of the streaming worker and waits for pipe EOF.
//! It exits when either the session or its containing Windows job goes away.
use anyhow::{ensure, Context, Result};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{Interface, BSTR, GUID, HRESULT, PCWSTR},
    Win32::{
        Devices::Properties::DEVPKEY_Device_FriendlyName,
        Media::Audio::{
            eConsole, eMultimedia, eRender, ERole, IMMDevice, IMMDeviceEnumerator,
            MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED, STGM_READ,
        },
    },
};
use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW};

const CABLE: &str = "CABLE Input (VB-Audio Virtual Cable)";
const ROLES: [ERole; 2] = [eConsole, eMultimedia];

// Windows exposes this interface on desktop editions but does not include
// it in the public SDK. Query its exact IID and fail closed if unavailable.
const POLICY_CLASS: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
#[repr(C)]
pub struct PolicyTable {
    base: windows::core::IUnknown_Vtbl,
    unused: [usize; 10],
    set_default: unsafe extern "system" fn(*mut std::ffi::c_void, PCWSTR, ERole) -> HRESULT,
}
windows_core::imp::com_interface!(Policy, PolicyTable, 0xf8679f50_850a_41cf_9c72_430f290290c8);

struct Device {
    id: Vec<u16>,
    name: String,
}
impl Device {
    fn read(device: &IMMDevice) -> Result<Self> {
        unsafe {
            let store = device.OpenPropertyStore(STGM_READ)?;
            let value = store.GetValue(std::ptr::from_ref(&DEVPKEY_Device_FriendlyName).cast())?;
            let name = BSTR::try_from(&value)?.to_string();
            let id = device.GetId()?;
            let mut owned = id.as_wide().to_vec();
            CoTaskMemFree(Some(id.0.cast()));
            owned.push(0);
            Ok(Self { id: owned, name })
        }
    }
}

struct Guard {
    devices: IMMDeviceEnumerator,
    policy: Policy,
    old: Device,
    cable: Device,
    armed: bool,
}
fn current(devices: &IMMDeviceEnumerator, role: ERole) -> Result<Device> {
    Device::read(&unsafe { devices.GetDefaultAudioEndpoint(eRender, role)? })
}
fn eligible(original: &str, expected: &str, cable: &str) -> bool {
    !original.is_empty()
        && original == expected
        && cable == CABLE
        && !original.contains("VB-Audio Virtual Cable")
}
impl Guard {
    fn open(speaker: &str, cable: &str) -> Result<Self> {
        let devices: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)? };
        let old = current(&devices, eConsole)?;
        ensure!(
            eligible(&old.name, speaker, cable) && current(&devices, eMultimedia)?.id == old.id,
            "Playback device changed"
        );
        let outputs = unsafe { devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
        let mut target = None;
        for i in 0..unsafe { outputs.GetCount()? } {
            let device = Device::read(&unsafe { outputs.Item(i)? })?;
            if device.name == CABLE {
                ensure!(target.is_none(), "Ambiguous virtual cable");
                target = Some(device);
            }
        }
        let policy = unsafe { CoCreateInstance(&POLICY_CLASS, None, CLSCTX_INPROC_SERVER)? };
        let mut guard = Self {
            devices,
            policy,
            old,
            cable: target.context("No cable output")?,
            armed: false,
        };
        for role in ROLES {
            let now = current(&guard.devices, role)?;
            if now.id == guard.cable.id {
                continue;
            }
            ensure!(now.id == guard.old.id, "Output changed while routing");
            guard.armed = true;
            guard.set(role, &guard.cable)?;
        }
        ensure!(guard.owns_both(), "Could not route media");
        Ok(guard)
    }
    fn owns_both(&self) -> bool {
        ROLES
            .iter()
            .all(|&role| current(&self.devices, role).is_ok_and(|x| x.id == self.cable.id))
    }
    fn set(&self, role: ERole, device: &Device) -> Result<()> {
        unsafe {
            (self.policy.vtable().set_default)(
                self.policy.as_raw(),
                PCWSTR(device.id.as_ptr()),
                role,
            )
            .ok()?;
        }
        Ok(())
    }
    fn restore(&mut self) -> Result<()> {
        if self.armed {
            for role in ROLES {
                // If the user picked another device, leave that choice alone.
                if current(&self.devices, role)?.id == self.cable.id {
                    self.set(role, &self.old)?;
                    ensure!(
                        current(&self.devices, role)?.id != self.cable.id,
                        "Speaker restore failed"
                    );
                }
            }
            self.armed = false;
        }
        Ok(())
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}
fn run_helper() -> Result<()> {
    let mut request = String::new();
    io::stdin().lock().take(4096).read_line(&mut request)?;
    let (speaker, cable): (String, String) = serde_json::from_str(&request)?;
    let mut guard = Guard::open(&speaker, &cable)?;
    println!("ready");
    io::stdout().flush()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = io::stdin().read(&mut [0u8; 1]);
        let _ = tx.send(());
    });
    while matches!(
        rx.recv_timeout(Duration::from_millis(750)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ) {
        if !guard.owns_both() {
            break;
        }
    }
    guard.restore()
}
pub fn serve() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let result = run_helper();
    unsafe {
        CoUninitialize();
    }
    result
}

pub struct Route {
    child: Child,
    closed: bool,
    check: Instant,
}
impl Route {
    pub fn start(speaker: &str, cable: &str) -> Result<Self> {
        ensure!(
            eligible(speaker, speaker, cable),
            "Select a physical Windows speaker first"
        );
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--speaker-route")
            .creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().context("Missing routing pipe")?;
        let mut route = Self {
            child,
            closed: false,
            check: Instant::now(),
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).take(32).read_line(&mut line);
            let _ = tx.send(line);
        });
        let stdin = route.child.stdin.as_mut().context("Routing unavailable")?;
        writeln!(stdin, "{}", serde_json::to_string(&(speaker, cable))?)?;
        stdin.flush()?;
        ensure!(
            rx.recv_timeout(Duration::from_secs(2))?.trim() == "ready",
            "Windows could not select the virtual cable"
        );
        Ok(route)
    }
    pub fn check(&mut self) -> Result<()> {
        let now = Instant::now();
        if now >= self.check {
            self.check = now + Duration::from_millis(250);
            ensure!(
                self.child.try_wait()?.is_none(),
                "Playback device changed. Select Both again."
            );
        }
        Ok(())
    }
    pub fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        self.child.stdin.take();
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait()? {
                ensure!(
                    status.success(),
                    "Check the default speaker in Windows Sound settings"
                );
                break;
            }
            ensure!(
                start.elapsed() < Duration::from_millis(1500),
                "Speaker restore is taking longer than expected"
            );
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}
impl Drop for Route {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn select_only_exact_cable_and_unchanged_physical_output() {
        assert!(eligible("Laptop", "Laptop", CABLE));
        assert!(!eligible("Laptop", "Headphones", CABLE));
        assert!(!eligible(
            "Laptop",
            "Laptop",
            "CABLE In 16ch (VB-Audio Virtual Cable)"
        ));
        assert!(!eligible(CABLE, CABLE, CABLE));
    }
}
