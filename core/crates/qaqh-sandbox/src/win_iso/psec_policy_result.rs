//! Zero-dependency bounded decoder for `"PSEP"` v1 FlatBuffers returned by
//! `processmodel.dll!Experimental_GetLastProcessSecurityEnvironmentPolicyResult`.

use std::fmt;

pub(crate) const POLICY_RESULT_VERSION: u32 = 1;
pub(crate) const MAX_RESULT_BYTES: usize = 131_072;
const MAX_DETAILS: usize = 64;
const MAX_RESOURCE_CHARS: usize = 32_768;

const FLAG_HAS_ACTIONABLE_DETAILS: u32 = 1;
const FLAG_RESOURCE_COMPLETE: u32 = 2;
const FLAG_RESOURCE_UNAVAILABLE: u32 = 4;
const KNOWN_FLAGS: u32 =
    FLAG_HAS_ACTIONABLE_DETAILS | FLAG_RESOURCE_COMPLETE | FLAG_RESOURCE_UNAVAILABLE;

const VT_RESULT_VERSION: usize = 4;
const VT_RESULT_MIN_READER_VERSION: usize = 6;
const VT_RESULT_OUTCOME: usize = 8;
const VT_RESULT_DETAILS: usize = 10;

const VT_DETAIL_FAILURE_CLASS: usize = 4;
const VT_DETAIL_FAILURE_REASON: usize = 6;
const VT_DETAIL_REQUIRED_ACTION: usize = 8;
const VT_DETAIL_RESOURCE_KIND: usize = 10;
const VT_DETAIL_VALUE_KIND: usize = 12;
const VT_DETAIL_FLAGS: usize = 14;
const VT_DETAIL_REQUESTED_VALUE: usize = 16;
const VT_DETAIL_REQUIRED_VALUE: usize = 18;
const VT_DETAIL_RESOURCE: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PolicyOutcome {
    Unknown,
    Blocked,
    EvaluationFailed,
    Other(u32),
}

impl PolicyOutcome {
    fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Unknown,
            1 => Self::Blocked,
            2 => Self::EvaluationFailed,
            other => Self::Other(other),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Blocked => "Blocked",
            Self::EvaluationFailed => "EvaluationFailed",
            Self::Other(_) => "Other",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PolicyFailureDetail {
    pub(crate) failure_class: u32,
    pub(crate) failure_reason: u32,
    pub(crate) required_action: u32,
    pub(crate) resource_kind: u32,
    pub(crate) value_kind: u32,
    pub(crate) flags: u32,
    pub(crate) requested_value: u64,
    pub(crate) required_value: u64,
    pub(crate) resource: Option<String>,
}

/// Omit raw `resource` strings from `Debug` (may contain local policy paths).
impl fmt::Debug for PolicyFailureDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PolicyFailureDetail")
            .field("failure_class", &failure_class_name(self.failure_class))
            .field("failure_reason", &failure_reason_name(self.failure_reason))
            .field(
                "required_action",
                &required_action_name(self.required_action),
            )
            .field("resource_kind", &resource_kind_name(self.resource_kind))
            .field("value_kind", &value_kind_name(self.value_kind))
            .field("flags", &self.flags)
            .field("requested_value", &self.requested_value)
            .field("required_value", &self.required_value)
            .field("resource", &self.resource.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedPolicyResult {
    pub(crate) outcome: PolicyOutcome,
    pub(crate) details: Vec<PolicyFailureDetail>,
}

impl DecodedPolicyResult {
    pub(crate) fn format_summary(&self) -> String {
        if self.details.is_empty() {
            return format!("outcome={}", self.outcome.as_str());
        }
        let mut parts = Vec::with_capacity(self.details.len().min(4) + 1);
        parts.push(format!("outcome={}", self.outcome.as_str()));
        for d in self.details.iter().take(4) {
            let mut item = format!(
                "{}/{} action={}",
                failure_class_name(d.failure_class),
                failure_reason_name(d.failure_reason),
                required_action_name(d.required_action),
            );
            if d.flags & FLAG_HAS_ACTIONABLE_DETAILS != 0 && d.flags & !KNOWN_FLAGS == 0 {
                if let Some(res) = &d.resource {
                    let kind = resource_kind_name(d.resource_kind);
                    item.push_str(&format!(" {kind}={res}"));
                }
                if d.value_kind != 0 {
                    item.push_str(&format!(
                        " {}({}->{})",
                        value_kind_name(d.value_kind),
                        d.requested_value,
                        d.required_value
                    ));
                }
            }
            parts.push(item);
        }
        if self.details.len() > 4 {
            parts.push(format!("+{} more", self.details.len() - 4));
        }
        parts.join("; ")
    }
}

fn failure_class_name(raw: u32) -> &'static str {
    match raw {
        0 => "None",
        1 => "Network",
        2 => "Filesystem",
        3 => "EnforcementMode",
        _ => "Unknown",
    }
}

fn failure_reason_name(raw: u32) -> &'static str {
    match raw {
        0 => "None",
        1 => "CapabilityNotAllowed",
        2 => "AccessExceedsCeiling",
        3 => "DenyRequired",
        4 => "RequestPathLimit",
        _ => "Unknown",
    }
}

fn required_action_name(raw: u32) -> &'static str {
    match raw {
        0 => "None",
        1 => "RemoveCapability",
        2 => "RestrictFilesystemAccess",
        3 => "ReducePathCount",
        _ => "Unknown",
    }
}

fn resource_kind_name(raw: u32) -> &'static str {
    match raw {
        0 => "None",
        1 => "Path",
        2 => "Capability",
        _ => "Unknown",
    }
}

fn value_kind_name(raw: u32) -> &'static str {
    match raw {
        0 => "None",
        1 => "Access",
        2 => "PathCount",
        _ => "Unknown",
    }
}

/// Strictly validate and decode a `"PSEP"` v1 FlatBuffer into structured diagnostics.
pub(crate) fn decode_policy_result(bytes: &[u8]) -> Result<DecodedPolicyResult, &'static str> {
    if bytes.len() < 8 || bytes.len() > MAX_RESULT_BYTES {
        return Err("native policy result has an invalid byte count");
    }
    if &bytes[4..8] != b"PSEP" {
        return Err("native policy result is not a PSEP FlatBuffer");
    }
    let root = read_u32(bytes, 0)? as usize;
    let root_tab = Table::new(bytes, root)?;

    let version = root_tab.read_u32(VT_RESULT_VERSION, 0)?;
    let min_reader = root_tab.read_u32(VT_RESULT_MIN_READER_VERSION, 1)?;
    if version != POLICY_RESULT_VERSION || min_reader != POLICY_RESULT_VERSION {
        return Err("native policy result does not match the requested V1 contract");
    }

    let outcome = PolicyOutcome::from_raw(root_tab.read_u32(VT_RESULT_OUTCOME, 0)?);
    let mut details = Vec::new();
    let mut total_resource_chars = 0usize;

    if let Some(vec_pos) = root_tab.follow_uoffset(VT_RESULT_DETAILS)? {
        let count = read_u32(bytes, vec_pos)? as usize;
        if count > MAX_DETAILS {
            return Err("native policy result exceeded the detail limit");
        }
        let elem_base = vec_pos
            .checked_add(4)
            .ok_or("native policy result offset overflow")?;
        let elem_end = count
            .checked_mul(4)
            .and_then(|len| elem_base.checked_add(len))
            .ok_or("native policy result vector out of bounds")?;
        if elem_end > bytes.len() {
            return Err("native policy result details vector truncated");
        }
        details.reserve(count);
        for i in 0..count {
            let slot = elem_base + i * 4;
            let rel = read_u32(bytes, slot)? as usize;
            if rel == 0 {
                return Err("native policy result contains a null detail offset");
            }
            let detail_pos = slot
                .checked_add(rel)
                .ok_or("native policy result detail offset overflow")?;
            let tab = Table::new(bytes, detail_pos)?;
            let flags = tab.read_u32(VT_DETAIL_FLAGS, 0)?;
            let resource = match tab.follow_uoffset(VT_DETAIL_RESOURCE)? {
                Some(res_vec_pos) => {
                    let units_len = read_u32(bytes, res_vec_pos)? as usize;
                    total_resource_chars = total_resource_chars
                        .checked_add(units_len.saturating_add(1))
                        .ok_or("native policy result resource size overflow")?;
                    if total_resource_chars > MAX_RESOURCE_CHARS {
                        return Err("native policy result exceeded the resource limit");
                    }
                    if flags & FLAG_RESOURCE_COMPLETE == 0 || flags & FLAG_RESOURCE_UNAVAILABLE != 0
                    {
                        return Err("native policy result has inconsistent resource metadata");
                    }
                    let data_start = res_vec_pos
                        .checked_add(4)
                        .ok_or("native policy result resource offset overflow")?;
                    let data_bytes = units_len
                        .checked_mul(2)
                        .ok_or("native policy result resource length overflow")?;
                    let data_end = data_start
                        .checked_add(data_bytes)
                        .ok_or("native policy result resource truncated")?;
                    if data_end > bytes.len() {
                        return Err("native policy result resource out of bounds");
                    }
                    let mut utf16 = Vec::with_capacity(units_len);
                    for j in 0..units_len {
                        utf16.push(read_u16(bytes, data_start + j * 2)?);
                    }
                    Some(String::from_utf16_lossy(&utf16))
                }
                None => None,
            };
            details.push(PolicyFailureDetail {
                failure_class: tab.read_u32(VT_DETAIL_FAILURE_CLASS, 0)?,
                failure_reason: tab.read_u32(VT_DETAIL_FAILURE_REASON, 0)?,
                required_action: tab.read_u32(VT_DETAIL_REQUIRED_ACTION, 0)?,
                resource_kind: tab.read_u32(VT_DETAIL_RESOURCE_KIND, 0)?,
                value_kind: tab.read_u32(VT_DETAIL_VALUE_KIND, 0)?,
                flags,
                requested_value: tab.read_u64(VT_DETAIL_REQUESTED_VALUE, 0)?,
                required_value: tab.read_u64(VT_DETAIL_REQUIRED_VALUE, 0)?,
                resource,
            });
        }
    }

    Ok(DecodedPolicyResult { outcome, details })
}

struct Table<'a> {
    buf: &'a [u8],
    pos: usize,
    vtable: usize,
    vtable_len: usize,
    table_len: usize,
}

impl<'a> Table<'a> {
    fn new(buf: &'a [u8], pos: usize) -> Result<Self, &'static str> {
        let soff = read_i32(buf, pos)? as isize;
        let vtable_i = (pos as isize)
            .checked_sub(soff)
            .ok_or("flatbuffer vtable underflow")?;
        if vtable_i < 0 {
            return Err("flatbuffer vtable before buffer start");
        }
        let vtable = vtable_i as usize;
        let vtable_len = read_u16(buf, vtable)? as usize;
        let table_len = read_u16(buf, vtable + 2)? as usize;
        if vtable_len < 4 || !vtable_len.is_multiple_of(2) {
            return Err("flatbuffer vtable length invalid");
        }
        if vtable.checked_add(vtable_len).is_none_or(|e| e > buf.len()) {
            return Err("flatbuffer vtable truncated");
        }
        if pos.checked_add(table_len).is_none_or(|e| e > buf.len()) {
            return Err("flatbuffer table truncated");
        }
        Ok(Self {
            buf,
            pos,
            vtable,
            vtable_len,
            table_len,
        })
    }

    fn field_offset(&self, voffset: usize, width: usize) -> Result<Option<usize>, &'static str> {
        if voffset + 2 > self.vtable_len {
            return Ok(None);
        }
        let rel = read_u16(self.buf, self.vtable + voffset)? as usize;
        if rel == 0 {
            return Ok(None);
        }
        if rel
            .checked_add(width)
            .is_none_or(|end| end > self.table_len)
        {
            return Err("flatbuffer field exceeds table bounds");
        }
        Ok(Some(self.pos + rel))
    }

    fn read_u32(&self, voffset: usize, default: u32) -> Result<u32, &'static str> {
        match self.field_offset(voffset, 4)? {
            Some(off) => read_u32(self.buf, off),
            None => Ok(default),
        }
    }

    fn read_u64(&self, voffset: usize, default: u64) -> Result<u64, &'static str> {
        match self.field_offset(voffset, 8)? {
            Some(off) => read_u64(self.buf, off),
            None => Ok(default),
        }
    }

    fn follow_uoffset(&self, voffset: usize) -> Result<Option<usize>, &'static str> {
        let Some(off) = self.field_offset(voffset, 4)? else {
            return Ok(None);
        };
        let rel = read_u32(self.buf, off)? as usize;
        if rel == 0 {
            return Err("flatbuffer uoffset is zero");
        }
        let target = off
            .checked_add(rel)
            .ok_or("flatbuffer uoffset overflow")?;
        if target >= self.buf.len() {
            return Err("flatbuffer uoffset out of bounds");
        }
        Ok(Some(target))
    }
}

fn read_u16(buf: &[u8], off: usize) -> Result<u16, &'static str> {
    let end = off.checked_add(2).ok_or("flatbuffer offset overflow")?;
    let slice = buf.get(off..end).ok_or("flatbuffer read_u16 out of bounds")?;
    Ok(u16::from_le_bytes(slice.try_into().unwrap()))
}

fn read_i32(buf: &[u8], off: usize) -> Result<i32, &'static str> {
    let end = off.checked_add(4).ok_or("flatbuffer offset overflow")?;
    let slice = buf.get(off..end).ok_or("flatbuffer read_i32 out of bounds")?;
    Ok(i32::from_le_bytes(slice.try_into().unwrap()))
}

fn read_u32(buf: &[u8], off: usize) -> Result<u32, &'static str> {
    let end = off.checked_add(4).ok_or("flatbuffer offset overflow")?;
    let slice = buf.get(off..end).ok_or("flatbuffer read_u32 out of bounds")?;
    Ok(u32::from_le_bytes(slice.try_into().unwrap()))
}

fn read_u64(buf: &[u8], off: usize) -> Result<u64, &'static str> {
    let end = off.checked_add(8).ok_or("flatbuffer offset overflow")?;
    let slice = buf.get(off..end).ok_or("flatbuffer read_u64 out of bounds")?;
    Ok(u64::from_le_bytes(slice.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_valid_psep(
        version: u32,
        min_reader: u32,
        outcome: u32,
        detail: Option<(u32, u32, u32, u32, u32, u32, u64, u64, Option<&str>)>,
    ) -> Vec<u8> {
        let mut b = super::super::psec_fb::FbWriter::new();
        let details_off = detail.map(|(fc, fr, ra, rk, vk, flags, req, reqd, res)| {
            let res_off = res.map(|s| {
                let units: Vec<u16> = s.encode_utf16().collect();
                b.pad(4);
                for u in units.iter().rev() {
                    b.prepend(&u.to_le_bytes());
                }
                b.prepend(&(units.len() as u32).to_le_bytes());
                b.len()
            });
            b.pad(8);
            b.prepend(&reqd.to_le_bytes()); // +40
            b.prepend(&req.to_le_bytes()); // +32
            b.write_opt_uoffset(res_off); // +28
            b.prepend(&flags.to_le_bytes()); // +24
            b.prepend(&vk.to_le_bytes()); // +20
            b.prepend(&rk.to_le_bytes()); // +16
            b.prepend(&ra.to_le_bytes()); // +12
            b.prepend(&fr.to_le_bytes()); // +8
            b.prepend(&fc.to_le_bytes()); // +4
            let tbl = b.reserve_u32(); // +0
            b.pad(2);
            let vt: [u16; 11] = [
                22, 48, 4, 8, 12, 16, 20, 24, 32, 40,
                if res_off.is_some() { 28 } else { 0 },
            ];
            for s in vt.iter().rev() {
                b.prepend(&s.to_le_bytes());
            }
            let vt_pos = b.len();
            b.patch_u32(tbl, ((vt_pos - tbl) as i32).to_le_bytes());

            b.pad(4);
            let pos = b.len() + 4;
            b.prepend(&((pos - tbl) as u32).to_le_bytes());
            b.prepend(&1u32.to_le_bytes());
            b.len()
        });

        b.pad(4);
        b.write_opt_uoffset(details_off); // +16
        b.prepend(&outcome.to_le_bytes()); // +12
        b.prepend(&min_reader.to_le_bytes()); // +8
        b.prepend(&version.to_le_bytes()); // +4
        let root_tbl = b.reserve_u32(); // +0
        b.pad(2);
        let root_vt: [u16; 6] = [12, 20, 4, 8, 12, if details_off.is_some() { 16 } else { 0 }];
        for s in root_vt.iter().rev() {
            b.prepend(&s.to_le_bytes());
        }
        let root_vt_pos = b.len();
        b.patch_u32(root_tbl, ((root_vt_pos - root_tbl) as i32).to_le_bytes());

        b.pad(4);
        b.prepend(b"PSEP");
        let root_pos = b.len() + 4;
        b.prepend(&((root_pos - root_tbl) as u32).to_le_bytes());
        b.finish()
    }

    #[test]
    fn decodes_valid_psep_and_redacts_debug() {
        let bytes = build_valid_psep(
            1,
            1,
            1,
            Some((
                1,
                1,
                1,
                2,
                0,
                FLAG_HAS_ACTIONABLE_DETAILS | FLAG_RESOURCE_COMPLETE,
                0,
                0,
                Some("internetClient"),
            )),
        );
        let decoded = decode_policy_result(&bytes).expect("valid PSEP");
        assert_eq!(decoded.outcome, PolicyOutcome::Blocked);
        assert_eq!(decoded.details.len(), 1);
        assert_eq!(
            decoded.details[0].resource.as_deref(),
            Some("internetClient")
        );
        assert!(
            decoded
                .format_summary()
                .contains("Network/CapabilityNotAllowed action=RemoveCapability Capability=internetClient")
        );
        assert!(!format!("{decoded:?}").contains("internetClient"));
    }

    #[test]
    fn rejects_malformed_and_inconsistent_psep_buffers() {
        assert!(decode_policy_result(&[]).is_err());
        assert!(decode_policy_result(b"1234PSEC").is_err());
        assert!(decode_policy_result(&vec![0u8; MAX_RESULT_BYTES + 1]).is_err());

        let bad_ver = build_valid_psep(2, 1, 1, None);
        assert!(decode_policy_result(&bad_ver).is_err());

        let bad_min = build_valid_psep(1, 2, 1, None);
        assert!(decode_policy_result(&bad_min).is_err());

        // Resource present without RESOURCE_COMPLETE must fail closed.
        let missing_complete = build_valid_psep(
            1,
            1,
            1,
            Some((2, 2, 2, 1, 1, FLAG_HAS_ACTIONABLE_DETAILS, 2, 1, Some(r"C:\secret"))),
        );
        assert!(decode_policy_result(&missing_complete).is_err());

        // Resource present with RESOURCE_UNAVAILABLE must fail closed.
        let unavailable = build_valid_psep(
            1,
            1,
            1,
            Some((
                2,
                2,
                2,
                1,
                1,
                FLAG_HAS_ACTIONABLE_DETAILS | FLAG_RESOURCE_COMPLETE | FLAG_RESOURCE_UNAVAILABLE,
                2,
                1,
                Some(r"C:\secret"),
            )),
        );
        assert!(decode_policy_result(&unavailable).is_err());
    }
}
