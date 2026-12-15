//! Local trust: issue exactly one leaf, discard the CA signing key, protect
//! the identity and passkey public data with the signed-in Windows user's DPAPI.
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use passkey_auth::{AuthenticationState, PasskeyCredential, RegistrationState, Webauthn};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose as EK, IsCa, Issuer,
    KeyPair, KeyUsagePurpose as KU,
};
use rustls::{
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    ServerConfig,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, net::Ipv4Addr, path::Path, ptr, sync::Arc, time::Instant};
use time::{Duration, OffsetDateTime};
use windows_sys::Win32::{
    Foundation::LocalFree, Security::Cryptography::*, Storage::FileSystem::*,
};

pub fn token() -> String {
    let mut r = [0u8; 32];
    getrandom::fill(&mut r).expect("Windows CSPRNG unavailable");
    URL_SAFE_NO_PAD.encode(r)
}
pub fn fingerprint(x: &[u8]) -> String {
    Sha256::digest(x)
        .iter()
        .map(|v| format!("{v:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}
fn dpapi(data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr() as _,
    };
    let mut output = unsafe { std::mem::zeroed() };
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error())
                .context("Cannot access Windows-protected identity");
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(bytes)
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Identity {
    pub ca: Vec<u8>,
    cert: Vec<u8>,
    key: Vec<u8>,
    pub expires: String,
    pub profile: Option<String>,
    pub binding: Option<String>,
    pub credential: Option<PasskeyCredential>,
    pub user: String,
}
impl Identity {
    pub fn create(host: &str) -> Result<Self> {
        let mut p = CertificateParams::new(vec![])?;
        let now = OffsetDateTime::now_utc();
        p.not_before = now - Duration::days(1);
        p.not_after = now + Duration::days(730);
        p.distinguished_name
            .push(DnType::CommonName, format!("Luma Desk {}", &token()[..8]));
        p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        p.key_usages = vec![KU::KeyCertSign, KU::CrlSign];
        let ca_key = KeyPair::generate()?;
        let ca = p.self_signed(&ca_key)?.der().to_vec();
        let issuer = Issuer::new(p, ca_key);
        let mut leaf = CertificateParams::new(vec![host.to_owned()])?;
        leaf.distinguished_name.push(DnType::CommonName, host);
        leaf.not_before = now - Duration::days(1);
        leaf.not_after = now + Duration::days(720);
        leaf.key_usages = vec![KU::DigitalSignature];
        leaf.extended_key_usages = vec![EK::ServerAuth];
        leaf.use_authority_key_identifier_extension = true;
        let key = KeyPair::generate()?;
        let cert = leaf.signed_by(&key, &issuer)?.der().to_vec();
        Ok(Self {
            ca,
            cert,
            key: key.serialize_der(),
            expires: leaf.not_after.date().to_string(),
            profile: None,
            binding: None,
            credential: None,
            user: token(),
        })
    }
    pub fn load(dir: &Path, host: &str) -> Result<Self> {
        let file = dir.join("identity.dat");
        if file.try_exists()? {
            return Ok(serde_json::from_slice(&dpapi(&fs::read(file)?, false)?)?);
        }
        fs::create_dir_all(dir)?;
        let new = Self::create(host)?;
        new.save(dir)?;
        Ok(new)
    }
    pub fn save(&self, dir: &Path) -> Result<()> {
        let tmp = dir.join("identity.new");
        let dest = dir.join("identity.dat");
        fs::write(&tmp, dpapi(&serde_json::to_vec(self)?, true)?)?;
        let to_wide = |p: &Path| {
            use std::os::windows::ffi::OsStrExt;
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        if unsafe {
            MoveFileExW(
                to_wide(&tmp).as_ptr(),
                to_wide(&dest).as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    pub fn tls(&self) -> Result<Arc<ServerConfig>> {
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let mut cfg = ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.cert.clone())],
                PrivatePkcs8KeyDer::from(self.key.clone()).into(),
            )?;
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(cfg))
    }
}

pub enum Ceremony {
    Register(RegistrationState),
    Login(AuthenticationState),
}
pub struct Once<T> {
    pub id: String,
    started: Instant,
    peer: Ipv4Addr,
    pub value: T,
}
impl<T> Once<T> {
    pub fn new(peer: Ipv4Addr, value: T) -> Self {
        Self {
            id: token(),
            peer,
            started: Instant::now(),
            value,
        }
    }
    pub fn alive(&self, secs: u64) -> bool {
        self.started.elapsed().as_secs() < secs
    }
    pub fn take(slot: &mut Option<Self>, id: &str, peer: Ipv4Addr, secs: u64) -> Result<T> {
        ensure!(
            slot.as_ref()
                .is_some_and(|s| s.id == id && s.peer == peer && s.alive(secs)),
            "Expired or invalid request"
        );
        Ok(slot.take().unwrap().value)
    }
}
pub fn verifier(host: &str, origin: &str) -> Webauthn {
    Webauthn::new(host, "Luma Desk", origin)
        .require_user_verification(true)
        .strict_base64(true)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bound_single_use() {
        let peer = Ipv4Addr::LOCALHOST;
        let mut t = Some(Once::new(peer, 123));
        let id = t.as_ref().unwrap().id.clone();
        assert!(Once::take(&mut t, &id, Ipv4Addr::UNSPECIFIED, 30).is_err());
        assert_eq!(Once::take(&mut t, &id, peer, 30).unwrap(), 123);
        assert!(Once::take(&mut t, &id, peer, 30).is_err())
    }
    #[test]
    fn protected() {
        let clear = token();
        let enc = dpapi(clear.as_bytes(), true).unwrap();
        assert_ne!(enc, clear.as_bytes());
        assert_eq!(dpapi(&enc, false).unwrap(), clear.as_bytes());
    }
}
