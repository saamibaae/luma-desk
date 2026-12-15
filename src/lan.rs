//! Only a Windows Private profile explicitly chosen at the laptop may host.
use anyhow::{ensure, Result};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use std::net::Ipv4Addr;
use windows::Win32::{Networking::NetworkListManager::*, System::Com::*};
use windows_sys::Win32::{NetworkManagement::IpHelper::*, Networking::WinSock::AF_INET};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lan {
    pub id: String,
    pub name: String,
    pub ip: Ipv4Addr,
    pub bits: u8,
}
impl Lan {
    pub fn allows(&self, peer: Ipv4Addr) -> bool {
        if self.ip.is_loopback() {
            return cfg!(feature = "lab") && peer == Ipv4Addr::LOCALHOST;
        }
        let mask = u32::MAX.checked_shl(32 - self.bits as u32).unwrap_or(0);
        peer.is_private()
            && self.bits >= 8
            && (u32::from(peer) & mask) == (u32::from(self.ip) & mask)
    }
    pub fn current(&self) -> bool {
        if self.ip.is_loopback() {
            return cfg!(feature = "lab");
        }
        networks().is_ok_and(|nets| nets.contains(self))
    }
    pub fn announce(&self, host: &str, port: u16) -> Result<Advert> {
        let svc = ServiceInfo::new(
            "_https._tcp.local.",
            "Luma Desk",
            &format!("{host}."),
            std::net::IpAddr::V4(self.ip),
            port,
            None,
        )?;
        let md = Advert(ServiceDaemon::new()?);
        // Native address changes refresh the listener. In mdns-sd 0.17.2 a zero interval can reschedule an already armed timer immediately.
        md.0.set_ip_check_interval(3600)?;
        md.0.disable_interface(IfKind::All)?;
        md.0.enable_interface(IfKind::Addr(self.ip.into()))?;
        md.0.register(svc)?;
        Ok(md)
    }
}
pub struct Advert(ServiceDaemon);
impl Drop for Advert {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}
struct ComGuard;
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
struct Addresses(*mut MIB_UNICASTIPADDRESS_TABLE);
impl Drop for Addresses {
    fn drop(&mut self) {
        unsafe { FreeMibTable(self.0.cast()) }
    }
}
pub fn networks() -> Result<Vec<Lan>> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _com = if init == windows::core::HRESULT(0x80010106u32 as i32) {
            None
        } else {
            init.ok()?;
            Some(ComGuard)
        };
        let m: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
        let nets = m.GetNetworks(NLM_ENUM_NETWORK_CONNECTED)?;
        let mut raw = std::ptr::null_mut();
        ensure!(
            GetUnicastIpAddressTable(AF_INET, &mut raw) == 0 && !raw.is_null(),
            "Cannot read Windows network adapters"
        );
        let _table = Addresses(raw);
        let rows = std::slice::from_raw_parts((*raw).Table.as_ptr(), (*raw).NumEntries as usize);
        let mut result = Vec::new();
        loop {
            let mut net = [None];
            nets.Next(&mut net, None)?;
            let Some(net) = net[0].take() else { break };
            if net.GetCategory()? != NLM_NETWORK_CATEGORY_PRIVATE {
                continue;
            }
            let connections = net.GetNetworkConnections()?;
            loop {
                let mut c = [None];
                connections.Next(&mut c, None)?;
                let Some(c) = c[0].take() else { break };
                let adapter = c.GetAdapterId()?;
                let mut luid = std::mem::zeroed();
                if ConvertInterfaceGuidToLuid(std::ptr::from_ref(&adapter).cast(), &mut luid) != 0 {
                    continue;
                }
                for row in rows {
                    if row.InterfaceLuid.Value != luid.Value
                        || row.SkipAsSource
                        || row.OnLinkPrefixLength < 8
                    {
                        continue;
                    }
                    let ip = Ipv4Addr::from(row.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes());
                    if ip.is_private() {
                        result.push(Lan {
                            id: format!("{:?}", net.GetNetworkId()?),
                            name: net.GetName()?.to_string(),
                            ip,
                            bits: row.OnLinkPrefixLength,
                        })
                    }
                }
            }
        }
        Ok(result)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peers() {
        let l = Lan {
            id: "".into(),
            name: "".into(),
            ip: "192.168.23.99".parse().unwrap(),
            bits: 24,
        };
        for (s, b) in [
            ("192.168.23.5", true),
            ("192.168.22.5", false),
            ("8.8.8.8", false),
            ("127.0.0.1", false),
        ] {
            assert_eq!(l.allows(s.parse().unwrap()), b)
        }
    }
}
