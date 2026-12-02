
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::ProcessPrng;
use windows::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows::Win32::Security::{GetSidSubAuthorityCount, PSID};
use windows::core::{PCWSTR, Result, w};

pub struct AppContainerProfile {
    pub name: String,

    pub sid_text: String,

    pub sid: Vec<u8>,
}

pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn container_name(workspace_key: &str) -> String {
    let mut name = format!("sbx{:016x}", fnv1a64(workspace_key.as_bytes()));
    if name.len() > 64 {
        name.truncate(64);
    }
    name
}

pub fn ensure_profile(name: &str) -> Result<AppContainerProfile> {
    let name_w: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let psid = match unsafe { DeriveAppContainerSidFromAppContainerName(PCWSTR(name_w.as_ptr())) } {
        Ok(psid) => psid,
        Err(_) => unsafe {

            CreateAppContainerProfile(
                PCWSTR(name_w.as_ptr()),
                PCWSTR(name_w.as_ptr()),
                w!("sbx app container"),
                None,
            )?
        },
    };
    let sid = unsafe { psid_bytes(psid) };
    let _ = unsafe { LocalFree(Some(HLOCAL(psid.0))) };
    Ok(AppContainerProfile {
        name: name.to_string(),
        sid_text: crate::win::sid::sid_to_string(&sid),
        sid,
    })
}

pub fn delete_profile(name: &str) -> Result<()> {
    let name_w: Vec<u16> = name.encode_utf16().chain([0]).collect();
    unsafe { DeleteAppContainerProfile(PCWSTR(name_w.as_ptr())) }
}

unsafe fn psid_bytes(psid: PSID) -> Vec<u8> {
    unsafe {
        let count = *GetSidSubAuthorityCount(psid) as usize;
        let len = 8 + 4 * count;
        let mut v = Vec::with_capacity(len);
        v.extend_from_slice(std::slice::from_raw_parts(psid.0 as *const u8, len));
        v
    }
}

pub fn random_suffix() -> String {
    let mut buf = [0u8; 4];
    unsafe {
        let _ = ProcessPrng(&mut buf);
    }

    hex::encode(buf)
}

pub fn capability_sid_from_name(name: &str) -> std::result::Result<Vec<u8>, String> {
    const WELLKNOWN: &[(&str, &str)] = &[
        ("internetClient", "S-1-15-3-1"),
        ("internetClientServer", "S-1-15-3-2"),
        ("privateNetworkClientServer", "S-1-15-3-3"),
    ];
    if let Some((_, sid_text)) = WELLKNOWN.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return crate::win::sid::parse_sid(sid_text);
    }

    if name.starts_with("S-1-15-3-") {
        return crate::win::sid::parse_sid(name);
    }
    Err(format!(
        "unknown capability {name:?}: 可用 well-known 名(internetClient/internetClientServer/privateNetworkClientServer)或原始 S-1-15-3-* SID"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_name_is_stable_and_alnum() {
        let a = container_name("AB01");
        let b = container_name("AB01");
        assert_eq!(a, b);
        assert!(a.starts_with("sbx"));
        assert!(a.len() <= 64);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, container_name("CD02"));
    }

    #[test]
    fn ensure_profile_is_idempotent_and_derives_sid() {
        let name = format!("sbxtest{}", random_suffix());
        let p1 = ensure_profile(&name).unwrap();
        assert!(p1.sid_text.starts_with("S-1-15-2-"), "{}", p1.sid_text);
        let p2 = ensure_profile(&name).unwrap();
        assert_eq!(p1.sid, p2.sid, "Derive 应返回同一 SID");
        delete_profile(&name).unwrap();
    }

    #[test]
    fn capability_names_resolve_and_unknown_fail_closed() {
        assert_eq!(
            capability_sid_from_name("internetClient").unwrap(),
            crate::win::sid::parse_sid("S-1-15-3-1").unwrap()
        );

        assert_eq!(
            capability_sid_from_name("InternetClientServer").unwrap(),
            crate::win::sid::parse_sid("S-1-15-3-2").unwrap()
        );

        let raw = "S-1-15-3-1024-1065365936-1281604716-3521732928-1150926906-3434589291-628479260-3460056385-3255099947";
        assert_eq!(
            capability_sid_from_name(raw).unwrap(),
            crate::win::sid::parse_sid(raw).unwrap()
        );

        assert!(capability_sid_from_name("runFullTrust").is_err());
        assert!(capability_sid_from_name("S-1-5-21-1-2-3-4").is_err());
        assert!(capability_sid_from_name("S-1-1-0").is_err());
        assert!(capability_sid_from_name("").is_err());
    }
}
