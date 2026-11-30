
use crate::win::events::EventSink;
use crate::win::policy::{AceMode, AceOp, AceTarget, Precreate};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    BuildTrusteeWithSidW, ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, DENY_ACCESS, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, GetNamedSecurityInfoW, SE_FILE_OBJECT, SE_OBJECT_TYPE, SE_REGISTRY_KEY,
    SetEntriesInAclW, SetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    ACL, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION, GetAce,
    GetAclInformation, MakeAbsoluteSD, NO_INHERITANCE, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
};
use windows::Win32::Storage::FileSystem::FILE_GENERIC_WRITE;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_ALL_ACCESS,
    KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, RegCloseKey, RegCreateKeyExW, RegOpenKeyExW,
};
use windows::core::{Error, PCWSTR, PWSTR, Result};

pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

const SDDL_REVISION_1: u32 = 1;

pub const WRITE_MASK: u32 = FILE_GENERIC_WRITE.0;

pub const READ_MASK: u32 = windows::Win32::Storage::FileSystem::FILE_GENERIC_READ.0
    | windows::Win32::Storage::FileSystem::FILE_EXECUTE.0;

pub const FULL_MASK: u32 = 0x001F01FF;

pub const REG_WRITE_MASK: u32 = KEY_WRITE.0;

pub const REG_READ_MASK: u32 = KEY_READ.0;

pub const REG_FULL_MASK: u32 = KEY_ALL_ACCESS.0;

const ACE_TYPE_ALLOWED: u8 = 0;
const ACE_TYPE_DENIED: u8 = 1;

fn wide(p: &Path) -> Vec<u16> {
    let mut v: Vec<u16> = p.as_os_str().encode_wide().collect();
    v.push(0);
    v
}

fn win32_err(code: windows::Win32::Foundation::WIN32_ERROR) -> Error {
    Error::from(windows::core::HRESULT::from_win32(code.0))
}

fn get_dacl(path: &Path) -> Result<(Option<*mut ACL>, PSECURITY_DESCRIPTOR)> {
    get_security(AceTarget::File, path)
}

fn registry_parts(path: &Path) -> io::Result<(HKEY, String, String)> {
    let text = path.as_os_str().to_string_lossy().replace('/', "\\");
    let (root_text, sub) = match text.split_once('\\') {
        Some((r, s)) => (r, s),
        None => (text.as_str(), ""),
    };
    let (hkey, full_root) = match root_text.to_ascii_uppercase().as_str() {
        "HKCU" | "HKEY_CURRENT_USER" => (HKEY_CURRENT_USER, "CURRENT_USER"),
        "HKLM" | "HKEY_LOCAL_MACHINE" => (HKEY_LOCAL_MACHINE, "LOCAL_MACHINE"),
        "HKCR" | "HKEY_CLASSES_ROOT" => (HKEY_CLASSES_ROOT, "CLASSES_ROOT"),
        "HKU" | "HKEY_USERS" => (HKEY_USERS, "USERS"),
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unsupported registry root: {other:?}"),
            ));
        }
    };
    Ok((hkey, sub.to_string(), format!("{full_root}\\{sub}")))
}

fn se_obj(target: AceTarget) -> SE_OBJECT_TYPE {
    match target {
        AceTarget::File => SE_FILE_OBJECT,
        AceTarget::Registry => SE_REGISTRY_KEY,
    }
}

fn security_name_w(target: AceTarget, path: &Path) -> io::Result<Vec<u16>> {
    match target {
        AceTarget::Registry => {
            let text = registry_parts(path)?.2;
            Ok(text.encode_utf16().chain([0]).collect())
        }
        _ => Ok(wide(path)),
    }
}

fn get_security(
    target: AceTarget,
    path: &Path,
) -> Result<(Option<*mut ACL>, PSECURITY_DESCRIPTOR)> {
    let w = security_name_w(target, path)?;
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    let code = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(w.as_ptr()),
            se_obj(target),
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            &mut sd,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(win32_err(code));
    }
    Ok((if dacl.is_null() { None } else { Some(dacl) }, sd))
}

pub fn count_aces(path: &Path, sid: &[u8], mode: AceMode) -> Result<u32> {
    count_aces_obj(AceTarget::File, path, sid, mode)
}

fn count_aces_obj(target: AceTarget, path: &Path, sid: &[u8], mode: AceMode) -> Result<u32> {

    let required = match target {
        AceTarget::File => mode.required_mask(),
        AceTarget::Registry => match mode {
            AceMode::Read => REG_READ_MASK,
            _ => REG_WRITE_MASK,
        },
    };
    let (dacl, sd) = get_security(target, path)?;
    let r = (|| {
        unsafe {
            let Some(dacl) = dacl else { return Ok(0u32) };
            let mut info = ACL_SIZE_INFORMATION::default();
            GetAclInformation(
                dacl,
                &mut info as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )?;
            let want_type = match mode {
                AceMode::Allow | AceMode::Read => ACE_TYPE_ALLOWED,
                AceMode::Deny => ACE_TYPE_DENIED,
            };
            let mut count = 0u32;
            for i in 0..info.AceCount {
                let mut pace: *mut core::ffi::c_void = std::ptr::null_mut();
                GetAce(dacl, i, &mut pace)?;
                if pace.is_null() {
                    continue;
                }

                let bytes = pace as *const u8;
                if *bytes != want_type {
                    continue;
                }
                let mask = u32::from_le_bytes([
                    bytes.add(4).read(),
                    bytes.add(5).read(),
                    bytes.add(6).read(),
                    bytes.add(7).read(),
                ]);
                if mask & required != required {
                    continue;
                }
                let ace_sid = PSID(bytes.add(8) as *mut core::ffi::c_void);
                let target = PSID(sid.as_ptr() as *mut core::ffi::c_void);
                if equal_sid(ace_sid, target) {
                    count += 1;
                }
            }
            Ok(count)
        }
    })();
    unsafe {
        if !sd.0.is_null() {
            LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    r
}

pub fn revoke_ace(path: &Path, sid: &[u8]) -> Result<bool> {
    revoke_ace_for(path, AceTarget::File, sid)
}

pub fn revoke_ace_for(path: &Path, target: AceTarget, sid: &[u8]) -> Result<bool> {

    match target {
        AceTarget::File => {
            if !path.exists() {
                return Ok(false);
            }
        }
        AceTarget::Registry => {
            if !has_ace_for(path, target, sid, AceMode::Allow)?
                && !has_ace_for(path, target, sid, AceMode::Deny)?
            {

                return Ok(false);
            }
        }
    }
    let (old_dacl, sd) = get_security(target, path)?;
    let r = (|| unsafe {
        let Some(old) = old_dacl else {
            return Ok(false);
        };
        let mut ea = EXPLICIT_ACCESS_W::default();
        BuildTrusteeWithSidW(
            &mut ea.Trustee,
            Some(PSID(sid.as_ptr() as *mut core::ffi::c_void)),
        );
        ea.grfAccessMode = windows::Win32::Security::Authorization::REVOKE_ACCESS;
        ea.grfAccessPermissions = 0;
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let code = SetEntriesInAclW(
            Some(std::slice::from_ref(&ea)),
            Some(old as *const ACL),
            &mut new_dacl,
        );
        if code != ERROR_SUCCESS {
            return Err(win32_err(code));
        }
        let name_w = security_name_w(target, path)?;
        let code = SetNamedSecurityInfoW(
            PCWSTR(name_w.as_ptr()),
            se_obj(target),
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_dacl),
            None,
        );
        let r = if code != ERROR_SUCCESS {
            Err(win32_err(code))
        } else {
            Ok(true)
        };
        if !new_dacl.is_null() {
            LocalFree(Some(HLOCAL(new_dacl as *mut core::ffi::c_void)));
        }
        r
    })();
    unsafe {
        if !sd.0.is_null() {
            LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    r
}

pub fn has_ace(path: &Path, sid: &[u8], mode: AceMode) -> Result<bool> {
    has_ace_for(path, AceTarget::File, sid, mode)
}

pub fn has_ace_for(path: &Path, target: AceTarget, sid: &[u8], mode: AceMode) -> Result<bool> {
    Ok(count_aces_obj(target, path, sid, mode)? > 0)
}

fn equal_sid(a: PSID, b: PSID) -> bool {
    unsafe { windows::Win32::Security::EqualSid(a, b).is_ok() }
}

pub fn add_ace(path: &Path, sid: &[u8], mode: AceMode, inherit_tree: bool) -> Result<bool> {
    add_ace_with_mask(path, sid, mode, inherit_tree, mode.required_mask())
}

pub fn add_ace_with_mask(
    path: &Path,
    sid: &[u8],
    mode: AceMode,
    inherit_tree: bool,
    mask: u32,
) -> Result<bool> {
    add_ace_with_mask_ex(path, sid, mode, inherit_tree, mask, false)
}

pub fn add_ace_protected(
    path: &Path,
    sid: &[u8],
    mode: AceMode,
    inherit_tree: bool,
    mask: u32,
) -> Result<bool> {
    add_ace_with_mask_ex(path, sid, mode, inherit_tree, mask, true)
}

pub fn add_ace_with_mask_ex(
    path: &Path,
    sid: &[u8],
    mode: AceMode,
    inherit_tree: bool,
    mask: u32,
    protected: bool,
) -> Result<bool> {
    add_ace_obj(
        AceTarget::File,
        path,
        sid,
        mode,
        inherit_tree,
        mask,
        protected,
    )
}

fn add_ace_obj(
    target: AceTarget,
    path: &Path,
    sid: &[u8],
    mode: AceMode,
    inherit_tree: bool,
    mask: u32,
    protected: bool,
) -> Result<bool> {
    if !protected && has_ace_for(path, target, sid, mode)? {
        return Ok(false);
    }
    let (old_dacl, sd) = get_security(target, path)?;
    let r = (|| unsafe {
        let mut ea = EXPLICIT_ACCESS_W::default();
        BuildTrusteeWithSidW(
            &mut ea.Trustee,
            Some(PSID(sid.as_ptr() as *mut core::ffi::c_void)),
        );
        ea.grfAccessPermissions = mask;
        ea.grfAccessMode = match mode {
            AceMode::Allow | AceMode::Read => GRANT_ACCESS,
            AceMode::Deny => DENY_ACCESS,
        };
        ea.grfInheritance = if inherit_tree {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            NO_INHERITANCE
        };
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let code = SetEntriesInAclW(
            Some(std::slice::from_ref(&ea)),
            old_dacl.map(|p| p as *const ACL),
            &mut new_dacl,
        );
        if code != ERROR_SUCCESS {
            return Err(win32_err(code));
        }
        let name_w = security_name_w(target, path)?;
        let si = if protected {
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            DACL_SECURITY_INFORMATION
        };
        let code = SetNamedSecurityInfoW(
            PCWSTR(name_w.as_ptr()),
            se_obj(target),
            si,
            None,
            None,
            Some(new_dacl),
            None,
        );
        let r = if code != ERROR_SUCCESS {
            Err(win32_err(code))
        } else {
            Ok(())
        };
        if !new_dacl.is_null() {
            LocalFree(Some(HLOCAL(new_dacl as *mut core::ffi::c_void)));
        }
        r
    })();
    unsafe {
        if !sd.0.is_null() {
            LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    r?;
    Ok(true)
}

pub fn ensure_no_reparse_components(path: &Path) -> io::Result<()> {
    let mut acc = PathBuf::new();
    let mut past_root = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => acc.push(comp.as_os_str()),
            Component::CurDir | Component::ParentDir | Component::Normal(_) => {
                acc.push(comp.as_os_str());
                if past_root {
                    if let Ok(md) = std::fs::symlink_metadata(&acc) {
                        if md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                format!(
                                    "ace target path traverses a reparse point: {}",
                                    acc.display()
                                ),
                            ));
                        }
                    }
                }
            }
        }
        past_root = true;
    }
    Ok(())
}

pub fn dacl_sddl(path: &Path) -> Result<Option<String>> {
    sddl_for(AceTarget::File, path)
}

pub fn sddl_for(target: AceTarget, path: &Path) -> Result<Option<String>> {
    let (dacl, sd) = get_security(target, path)?;
    let r = (|| unsafe {
        let Some(_) = dacl else { return Ok(None) };
        let mut pw = PWSTR::null();
        let mut len = 0u32;
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut pw,
            Some(&mut len),
        )?;
        if pw.is_null() {
            return Ok(None);
        }
        let mut end = 0usize;
        while *pw.0.add(end) != 0 {
            end += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pw.0, end));
        let _ = LocalFree(Some(HLOCAL(pw.0 as *mut core::ffi::c_void)));
        Ok(Some(s))
    })();
    unsafe {
        if !sd.0.is_null() {
            LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    r
}

pub fn restore_dacl_from_sddl(path: &Path, sddl: &str) -> Result<()> {
    restore_sddl_for(AceTarget::File, path, sddl)
}

pub fn restore_sddl_for(target: AceTarget, path: &Path, sddl: &str) -> Result<()> {
    unsafe {
        let s: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut psd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(s.as_ptr()),
            SDDL_REVISION_1,
            &mut psd,
            None,
        )?;
        let r = (|| {

            let mut abs_len = 0u32;
            let mut dacl_len = 0u32;
            let mut sacl_len = 0u32;
            let mut own_len = 0u32;
            let mut grp_len = 0u32;
            let _ = MakeAbsoluteSD(
                psd,
                None,
                &mut abs_len,
                None,
                &mut dacl_len,
                None,
                &mut sacl_len,
                None,
                &mut own_len,
                None,
                &mut grp_len,
            );
            if abs_len == 0 || dacl_len == 0 {
                return Err(Error::from(windows::core::HRESULT::from_win32(
                    windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER.0,
                )));
            }
            let mut abs_buf = vec![0u8; abs_len as usize];
            let mut dacl_buf = vec![0u8; dacl_len as usize];
            let mut sacl_buf = vec![0u8; sacl_len as usize];
            let mut own_buf = vec![0u8; own_len as usize];
            let mut grp_buf = vec![0u8; grp_len as usize];
            MakeAbsoluteSD(
                psd,
                Some(PSECURITY_DESCRIPTOR(
                    abs_buf.as_mut_ptr() as *mut core::ffi::c_void
                )),
                &mut abs_len,
                Some(dacl_buf.as_mut_ptr() as *mut ACL),
                &mut dacl_len,
                Some(sacl_buf.as_mut_ptr() as *mut ACL),
                &mut sacl_len,
                Some(PSID(own_buf.as_mut_ptr() as *mut core::ffi::c_void)),
                &mut own_len,
                Some(PSID(grp_buf.as_mut_ptr() as *mut core::ffi::c_void)),
                &mut grp_len,
            )?;
            let name_w = security_name_w(target, path)?;
            let code = SetNamedSecurityInfoW(
                PCWSTR(name_w.as_ptr()),
                se_obj(target),
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(dacl_buf.as_mut_ptr() as *mut ACL),
                None,
            );
            if code != ERROR_SUCCESS {
                return Err(win32_err(code));
            }
            Ok(())
        })();
        LocalFree(Some(HLOCAL(psd.0)));
        r
    }
}

const WRITE_INTEREST_MASK: u32 = 0x0002 | 0x0004 | 0x0010 | 0x0100 | 0x0001_0000 | 0x0004_0000;

pub fn wellknown_write_grants(path: &Path) -> Result<Vec<&'static str>> {
    const SUBJECTS: &[(&str, &str)] = &[
        ("Everyone", "S-1-1-0"),
        ("AuthenticatedUsers", "S-1-5-11"),
        ("BUILTIN\\Users", "S-1-5-32-545"),
    ];
    let subjects: Vec<(&'static str, Vec<u8>)> = SUBJECTS
        .iter()
        .filter_map(|(label, text)| crate::win::sid::parse_sid(text).ok().map(|s| (*label, s)))
        .collect();
    let (dacl, sd) = get_dacl(path)?;
    let r = (|| unsafe {
        let Some(dacl) = dacl else {
            return Ok(Vec::new());
        };
        let mut info = ACL_SIZE_INFORMATION::default();
        GetAclInformation(
            dacl,
            &mut info as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )?;
        let mut found: Vec<&'static str> = Vec::new();
        for i in 0..info.AceCount {
            let mut pace: *mut core::ffi::c_void = std::ptr::null_mut();
            if GetAce(dacl, i, &mut pace).is_err() || pace.is_null() {
                continue;
            }
            let bytes = pace as *const u8;
            if *bytes != ACE_TYPE_ALLOWED {
                continue;
            }
            let mask = u32::from_le_bytes([
                bytes.add(4).read(),
                bytes.add(5).read(),
                bytes.add(6).read(),
                bytes.add(7).read(),
            ]);
            if mask & WRITE_INTEREST_MASK == 0 {
                continue;
            }
            let ace_sid = PSID(bytes.add(8) as *mut core::ffi::c_void);
            for (label, sid) in &subjects {
                let target = PSID(sid.as_ptr() as *mut core::ffi::c_void);
                if equal_sid(ace_sid, target) && !found.contains(label) {
                    found.push(label);
                }
            }
        }
        Ok(found)
    })();
    unsafe {
        if !sd.0.is_null() {
            LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    r
}

struct ScanState {
    findings: Vec<PathBuf>,
    visited: usize,
    max_entries: usize,
}

pub fn scan_everyone_writable(
    root: &Path,
    max_depth: u32,
    max_entries: usize,
) -> io::Result<Vec<PathBuf>> {
    let mut st = ScanState {
        findings: Vec::new(),
        visited: 0,
        max_entries,
    };
    if let Ok(md) = std::fs::symlink_metadata(root) {
        if md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && !wellknown_write_grants(root).unwrap_or_default().is_empty()
        {
            st.findings.push(root.to_path_buf());
        }
        if md.is_dir() {
            scan_walk(root, 0, max_depth, &mut st)?;
        }
    }
    Ok(st.findings)
}

fn scan_walk(dir: &Path, depth: u32, max_depth: u32, st: &mut ScanState) -> io::Result<()> {
    if depth > max_depth || st.visited >= st.max_entries {
        return Ok(());
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        if st.visited >= st.max_entries {
            return Ok(());
        }
        st.visited += 1;
        let path = entry.path();
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            continue;
        }
        if !wellknown_write_grants(&path).unwrap_or_default().is_empty() {
            st.findings.push(path.clone());
        }
        if md.is_dir() {
            scan_walk(&path, depth + 1, max_depth, st)?;
        }
    }
    Ok(())
}

pub fn apply_ops(ops: &[AceOp], sink: &dyn EventSink) -> io::Result<Vec<Option<String>>> {
    let mut snapshots: Vec<Option<String>> = Vec::with_capacity(ops.len());
    for op in ops {

        if op.kind == AceTarget::File {
            ensure_no_reparse_components(&op.path)?;
        }
        match op.kind {
            AceTarget::File => {
                if op.precreate != Precreate::None && !op.path.exists() {
                    match op.precreate {
                        Precreate::File => {
                            let _ = std::fs::File::create(&op.path)?;
                        }
                        Precreate::Dir => std::fs::create_dir_all(&op.path)?,
                        Precreate::None => {}
                    };
                }
                if !op.path.exists() {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("ace target missing: {}", op.path.display()),
                    ));
                }
            }
            AceTarget::Registry => {
                ensure_registry_key(&op.path, op.precreate)?;
            }
        }

        let sddl = sddl_for(op.kind, &op.path).ok().flatten();

        let mask = match op.kind {
            AceTarget::File => {
                if op.full_mask {
                    FULL_MASK
                } else {
                    op.mode.required_mask()
                }
            }
            AceTarget::Registry => REG_FULL_MASK,
        };
        let applied = add_ace_obj(
            op.kind,
            &op.path,
            &op.sid,
            op.mode,
            op.inherit_tree,
            mask,
            false,
        )
        .map_err(|e| io::Error::other(format!("add_ace {}: {e}", op.path.display())))?;
        let mode = match op.mode {
            AceMode::Allow => "allow",
            AceMode::Deny => "deny",
            AceMode::Read => "read",
        };
        sink.emit(
            &crate::win::events::Event::new("acl_apply")
                .with_path(op.path.display().to_string())
                .with_detail(serde_json::json!({ "mode": mode, "applied": applied })),
        );
        snapshots.push(sddl);
    }
    Ok(snapshots)
}

fn ensure_registry_key(path: &Path, precreate: Precreate) -> io::Result<()> {
    let (hroot, sub, _) = registry_parts(path)?;
    let sub_w: Vec<u16> = sub.encode_utf16().chain([0]).collect();
    unsafe {
        let mut hkey = HKEY::default();
        let code = RegOpenKeyExW(hroot, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hkey);
        if code == ERROR_SUCCESS {
            let _ = RegCloseKey(hkey);
            return Ok(());
        }
        if precreate == Precreate::None {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("registry key missing: {}", path.display()),
            ));
        }
        let code = RegCreateKeyExW(
            hroot,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if code != ERROR_SUCCESS {
            return Err(io::Error::other(format!(
                "registry precreate {}: win32 error {}",
                path.display(),
                code.0
            )));
        }
        let _ = RegCloseKey(hkey);
        Ok(())
    }
}
