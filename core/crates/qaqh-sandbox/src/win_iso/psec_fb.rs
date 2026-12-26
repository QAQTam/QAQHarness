//! Minimal, byte-exact PSEC v1.0 FlatBuffer encoder (`"PSEC"` identifier)
//! consumed by `processmodel.dll!CreateProcessSecurityEnvironment`.
//!
//! Layout matches Microsoft's `ProcessSecurityEnvironment` v1.0 schema:
//! - VT_VERSION (4): `SchemaVersion { major: u16=1, minor: u16=0 }`
//! - VT_CAPABILITIES (6): optional UTF-8 capability string (`"internetClient"`
//!   only when `NetworkPolicy::Allow`; loopback is NEVER enabled)
//! - VT_DISALLOW_WIN32K_SYSTEM_CALLS (8): omitted (false, matching ADR-0080 §5)
//! - VT_UI_RESTRICTIONS (10): omitted (0; outer Utility Session already isolates desktop)
//! - VT_FS_READ_WRITE (12): vector of UTF-8 paths
//! - VT_FS_READ_ONLY (14): vector of UTF-8 paths
//! - VT_FS_DENY (16): vector of UTF-8 paths

use qaqh_config_schema::policy::NetworkPolicy;

/// Encode a strict PSEC v1.0 specification buffer from already-validated
/// `PreparedPlan` path lists and network policy.
pub(crate) fn encode_psec_v1(
    readwrite: &[String],
    readonly: &[String],
    denied: &[String],
    network: NetworkPolicy,
) -> Vec<u8> {
    encode_psec_v1_with_learning_log(readwrite, readonly, denied, network, false)
}

/// Encode a strict PSEC v1.0 specification buffer, optionally enabling
/// `learningModeLogging` (strict deny-and-record: accesses remain denied while
/// kernel denial events are emitted to the caller's learning-mode trace).
pub(crate) fn encode_psec_v1_with_learning_log(
    readwrite: &[String],
    readonly: &[String],
    denied: &[String],
    network: NetworkPolicy,
    learning_mode_logging: bool,
) -> Vec<u8> {
    let mut b = FbWriter::new();

    // PSEC v1 encodes multiple capabilities as a comma-separated UTF-8 string
    // (loopback and permissive audit toggles are never emitted here).
    let cap_str: Option<&'static str> = match (network, learning_mode_logging) {
        (NetworkPolicy::Allow, true) => Some("internetClient,learningModeLogging"),
        (NetworkPolicy::Allow, false) => Some("internetClient"),
        (NetworkPolicy::Deny, true) => Some("learningModeLogging"),
        (NetworkPolicy::Deny, false) => None,
    };
    let cap_off = cap_str.map(|s| b.write_string(s));
    let rw_off = (!readwrite.is_empty()).then(|| b.write_string_vec(readwrite));
    let ro_off = (!readonly.is_empty()).then(|| b.write_string_vec(readonly));
    let deny_off = (!denied.is_empty()).then(|| b.write_string_vec(denied));

    // Table fields in fixed order (all 4-byte aligned):
    //   +0: soffset32 to vtable
    //   +4: SchemaVersion { major: u16=1, minor: u16=0 }  [VT=4]
    //   +8: uoffset32 capabilities (or 0 if absent)       [VT=6]
    //  +12: uoffset32 fs_read_write (or 0 if absent)      [VT=12]
    //  +16: uoffset32 fs_read_only (or 0 if absent)       [VT=14]
    //  +20: uoffset32 fs_deny (or 0 if absent)            [VT=16]
    // Total table size = 24 bytes.
    b.pad(4);
    b.write_opt_uoffset(deny_off);
    b.write_opt_uoffset(ro_off);
    b.write_opt_uoffset(rw_off);
    b.write_opt_uoffset(cap_off);
    b.prepend(&0u16.to_le_bytes()); // minor = 0
    b.prepend(&1u16.to_le_bytes()); // major = 1
    let table_start = b.reserve_u32();

    // vtable: header (size=18, table_size=24) + 7 field slots (VT 4..=16)
    b.pad(2);
    let vt: [u16; 9] = [
        18,                                   // vtable byte length
        24,                                   // table byte length
        4,                                    // VT_VERSION (4)
        if cap_off.is_some() { 8 } else { 0 },// VT_CAPABILITIES (6)
        0,                                    // VT_DISALLOW_WIN32K_SYSTEM_CALLS (8)
        0,                                    // VT_UI_RESTRICTIONS (10)
        if rw_off.is_some() { 12 } else { 0 },// VT_FS_READ_WRITE (12)
        if ro_off.is_some() { 16 } else { 0 },// VT_FS_READ_ONLY (14)
        if deny_off.is_some() { 20 } else { 0 }, // VT_FS_DENY (16)
    ];
    for &slot in vt.iter().rev() {
        b.prepend(&slot.to_le_bytes());
    }
    let vtable_start = b.len();

    // In the reversed buffer, front_pos = total - rev_pos, so
    // table_front - vtable_front = vtable_start - table_start (> 0).
    let soffset = (vtable_start - table_start) as i32;
    b.patch_u32(table_start, soffset.to_le_bytes());

    // File identifier "PSEC" at bytes [4..8] and root uoffset32 at [0..4].
    b.pad(4);
    b.prepend(b"PSEC");
    let root_off_pos = b.len() + 4;
    b.prepend(&((root_off_pos - table_start) as u32).to_le_bytes());

    b.finish()
}

/// Reversed-growth FlatBuffer builder (bytes are pushed back-to-front, then
/// reversed once on `finish()`).
struct FbWriter {
    buf: Vec<u8>,
}

impl FbWriter {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(512),
        }
    }

    fn len(&self) -> usize {
        self.buf.len()
    }

    fn pad(&mut self, align: usize) {
        while !self.buf.len().is_multiple_of(align) {
            self.buf.push(0);
        }
    }

    fn prepend(&mut self, bytes: &[u8]) {
        for &byte in bytes.iter().rev() {
            self.buf.push(byte);
        }
    }

    fn write_string(&mut self, value: &str) -> usize {
        let utf8 = value.as_bytes();
        while !(self.buf.len() + 1 + utf8.len()).is_multiple_of(4) {
            self.buf.push(0);
        }
        self.buf.push(0); // NUL terminator at end of string
        self.prepend(utf8);
        self.prepend(&(utf8.len() as u32).to_le_bytes());
        self.buf.len()
    }

    fn write_string_vec(&mut self, items: &[String]) -> usize {
        let mut offsets = Vec::with_capacity(items.len());
        for item in items.iter().rev() {
            offsets.push(self.write_string(item));
        }
        self.pad(4);
        // `offsets` is already in reverse order (last item first); write uoffset32s back-to-front.
        for off in offsets {
            let pos = self.buf.len() + 4;
            self.prepend(&((pos - off) as u32).to_le_bytes());
        }
        self.prepend(&(items.len() as u32).to_le_bytes());
        self.buf.len()
    }

    fn write_opt_uoffset(&mut self, target: Option<usize>) {
        match target {
            Some(off) => {
                let pos = self.buf.len() + 4;
                self.prepend(&((pos - off) as u32).to_le_bytes());
            }
            None => self.prepend(&0u32.to_le_bytes()),
        }
    }

    fn reserve_u32(&mut self) -> usize {
        self.prepend(&[0u8; 4]);
        self.buf.len()
    }

    fn patch_u32(&mut self, rev_pos: usize, le_bytes: [u8; 4]) {
        let base = rev_pos - 4;
        self.buf[base + 3] = le_bytes[0];
        self.buf[base + 2] = le_bytes[1];
        self.buf[base + 1] = le_bytes[2];
        self.buf[base] = le_bytes[3];
    }

    fn finish(mut self) -> Vec<u8> {
        self.buf.reverse();
        self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_psec_v1_header_and_string_tables() {
        let data = encode_psec_v1(
            &[r"C:\ws".into()],
            &[r"C:\tool".into()],
            &[r"C:\ws\.git".into()],
            NetworkPolicy::Deny,
        );
        assert_eq!(&data[4..8], b"PSEC");
        let root_off = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
        assert!(root_off < data.len());
        let soff = i32::from_le_bytes(data[root_off..root_off + 4].try_into().unwrap());
        assert!(soff > 0);
        let vtable = (root_off as isize - soff as isize) as usize;
        assert_eq!(u16::from_le_bytes(data[vtable..vtable + 2].try_into().unwrap()), 18);
        assert_eq!(u16::from_le_bytes(data[vtable + 2..vtable + 4].try_into().unwrap()), 24);
        // NetworkPolicy::Deny must NOT include internetClient capability.
        assert!(!data.windows(b"internetClient".len()).any(|w| w == b"internetClient"));

        let allow = encode_psec_v1(&[r"C:\ws".into()], &[], &[], NetworkPolicy::Allow);
        assert!(allow.windows(b"internetClient".len()).any(|w| w == b"internetClient"));
        assert!(!allow.windows(b"networkLoopback".len()).any(|w| w == b"networkLoopback"));

        let deny_lm = encode_psec_v1_with_learning_log(
            &[r"C:\ws".into()],
            &[],
            &[],
            NetworkPolicy::Deny,
            true,
        );
        assert!(deny_lm.windows(b"learningModeLogging".len()).any(|w| w == b"learningModeLogging"));
        assert!(!deny_lm.windows(b"internetClient".len()).any(|w| w == b"internetClient"));

        let allow_lm = encode_psec_v1_with_learning_log(
            &[r"C:\ws".into()],
            &[],
            &[],
            NetworkPolicy::Allow,
            true,
        );
        assert!(
            allow_lm
                .windows(b"internetClient,learningModeLogging".len())
                .any(|w| w == b"internetClient,learningModeLogging")
        );
    }
}
