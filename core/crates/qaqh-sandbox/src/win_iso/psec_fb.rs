//! Minimal, byte-exact PSEC v1.0/v1.1 FlatBuffer encoder (`"PSEC"` identifier)
//! consumed by `processmodel.dll!CreateProcessSecurityEnvironment`.
//!
//! Layout matches Microsoft's `ProcessSecurityEnvironment` v1 schema:
//! - VT_VERSION (4): `SchemaVersion { major: u16=1, minor: u16=0|1 }`
//! - VT_CAPABILITIES (6): optional UTF-8 capability string (`"internetClient"`
//!   only when `NetworkPolicy::Allow`; loopback is NEVER enabled)
//! - VT_DISALLOW_WIN32K_SYSTEM_CALLS (8): omitted (false, matching ADR-0080 §5)
//! - VT_UI_RESTRICTIONS (10): omitted (0; outer Utility Session already isolates desktop)
//! - VT_FS_READ_WRITE (12): vector of UTF-8 paths
//! - VT_FS_READ_ONLY (14): vector of UTF-8 paths
//! - VT_FS_DENY (16): vector of UTF-8 paths
//! - VT_NETWORK_POLICY (18, PSEC 1.1+): explicit `egress` (`allow`/`deny`) and
//!   `ingress` (`default_action=deny`, `host_loopback=deny`)

use qaqh_config_schema::policy::NetworkPolicy;

use super::psec_api::PsecVersion;

const FILTER_ACTION_DENY: u8 = 0;
const FILTER_ACTION_ALLOW: u8 = 1;

/// Encode a strict PSEC FlatBuffer negotiated to `version` (`1.0` or `1.1`).
pub(crate) fn encode_psec(
    readwrite: &[String],
    readonly: &[String],
    denied: &[String],
    network: NetworkPolicy,
    version: PsecVersion,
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

    let use_network_policy = version >= PsecVersion::V1_1;
    let network_off = use_network_policy.then(|| write_network_policy(&mut b, network));

    // Table fields in fixed order (all 4-byte aligned):
    //   +0: soffset32 to vtable
    //   +4: SchemaVersion { major: u16=1, minor: u16=0|1 } [VT=4]
    //   +8: uoffset32 capabilities (or 0 if absent)        [VT=6]
    //  +12: uoffset32 fs_read_write (or 0 if absent)       [VT=12]
    //  +16: uoffset32 fs_read_only (or 0 if absent)        [VT=14]
    //  +20: uoffset32 fs_deny (or 0 if absent)             [VT=16]
    //  +24: uoffset32 network_policy (PSEC 1.1+ only)      [VT=18]
    b.pad(4);
    if use_network_policy {
        b.write_opt_uoffset(network_off);
    }
    b.write_opt_uoffset(deny_off);
    b.write_opt_uoffset(ro_off);
    b.write_opt_uoffset(rw_off);
    b.write_opt_uoffset(cap_off);
    let minor = if use_network_policy { 1u16 } else { 0u16 };
    b.prepend(&minor.to_le_bytes());
    b.prepend(&1u16.to_le_bytes());
    let table_start = b.reserve_u32();

    b.pad(2);
    let cap_slot = if cap_off.is_some() { 8 } else { 0 };
    let rw_slot = if rw_off.is_some() { 12 } else { 0 };
    let ro_slot = if ro_off.is_some() { 16 } else { 0 };
    let deny_slot = if deny_off.is_some() { 20 } else { 0 };
    if use_network_policy {
        let vt: [u16; 10] = [
            20, // vtable byte length
            28, // table byte length
            4,  // VT_VERSION (4)
            cap_slot,
            0, // VT_DISALLOW_WIN32K_SYSTEM_CALLS (8)
            0, // VT_UI_RESTRICTIONS (10)
            rw_slot,
            ro_slot,
            deny_slot,
            24, // VT_NETWORK_POLICY (18)
        ];
        for &slot in vt.iter().rev() {
            b.prepend(&slot.to_le_bytes());
        }
    } else {
        let vt: [u16; 9] = [
            18, // vtable byte length
            24, // table byte length
            4,  // VT_VERSION (4)
            cap_slot,
            0, // VT_DISALLOW_WIN32K_SYSTEM_CALLS (8)
            0, // VT_UI_RESTRICTIONS (10)
            rw_slot,
            ro_slot,
            deny_slot,
        ];
        for &slot in vt.iter().rev() {
            b.prepend(&slot.to_le_bytes());
        }
    }
    let vtable_start = b.len();

    let soffset = (vtable_start - table_start) as i32;
    b.patch_u32(table_start, soffset.to_le_bytes());

    // File identifier "PSEC" at bytes [4..8] and root uoffset32 at [0..4].
    b.pad(4);
    b.prepend(b"PSEC");
    let root_off_pos = b.len() + 4;
    b.prepend(&((root_off_pos - table_start) as u32).to_le_bytes());

    b.finish()
}

fn write_network_policy(b: &mut FbWriter, network: NetworkPolicy) -> usize {
    let egress_action = match network {
        NetworkPolicy::Allow => FILTER_ACTION_ALLOW,
        NetworkPolicy::Deny => FILTER_ACTION_DENY,
    };

    // EndpointPolicy table (table_size=5, 4-byte aligned with 3 pad bytes):
    //   +0: soffset32, +4: i8 default_action [VT=4]
    b.pad(4);
    b.prepend(&[0u8, 0u8, 0u8]);
    b.prepend(&[egress_action]);
    let egress_tbl = b.reserve_u32();
    b.pad(2);
    for &slot in [6u16, 5, 4].iter().rev() {
        b.prepend(&slot.to_le_bytes());
    }
    let egress_vt = b.len();
    b.patch_u32(egress_tbl, ((egress_vt - egress_tbl) as i32).to_le_bytes());

    // IngressPolicy table (table_size=6, 4-byte aligned with 2 pad bytes):
    //   +0: soffset32, +4: i8 default_action (deny) [VT=4], +5: i8 host_loopback (deny) [VT=6]
    b.pad(4);
    b.prepend(&[0u8, 0u8]);
    b.prepend(&[FILTER_ACTION_DENY]); // host_loopback = deny
    b.prepend(&[FILTER_ACTION_DENY]); // default_action = deny
    let ingress_tbl = b.reserve_u32();
    b.pad(2);
    for &slot in [8u16, 6, 4, 5].iter().rev() {
        b.prepend(&slot.to_le_bytes());
    }
    let ingress_vt = b.len();
    b.patch_u32(
        ingress_tbl,
        ((ingress_vt - ingress_tbl) as i32).to_le_bytes(),
    );

    // NetworkPolicy table (table_size=12):
    //   +0: soffset32, +4: egress [VT=6], +8: ingress [VT=10]
    b.pad(4);
    b.write_opt_uoffset(Some(ingress_tbl));
    b.write_opt_uoffset(Some(egress_tbl));
    let net_tbl = b.reserve_u32();
    b.pad(2);
    for &slot in [12u16, 12, 0, 4, 0, 8].iter().rev() {
        b.prepend(&slot.to_le_bytes());
    }
    let net_vt = b.len();
    b.patch_u32(net_tbl, ((net_vt - net_tbl) as i32).to_le_bytes());
    net_tbl
}

/// Reversed-growth FlatBuffer builder (bytes are pushed back-to-front, then
/// reversed once on `finish()`).
pub(super) struct FbWriter {
    buf: Vec<u8>,
}

impl FbWriter {
    pub(super) fn new() -> Self {
        Self {
            buf: Vec::with_capacity(512),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.buf.len()
    }

    pub(super) fn pad(&mut self, align: usize) {
        while !self.buf.len().is_multiple_of(align) {
            self.buf.push(0);
        }
    }

    pub(super) fn prepend(&mut self, bytes: &[u8]) {
        for &byte in bytes.iter().rev() {
            self.buf.push(byte);
        }
    }

    fn write_string(&mut self, value: &str) -> usize {
        let utf8 = value.as_bytes();
        while !(self.buf.len() + 1 + utf8.len()).is_multiple_of(4) {
            self.buf.push(0);
        }
        self.buf.push(0);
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
        for off in offsets {
            let pos = self.buf.len() + 4;
            self.prepend(&((pos - off) as u32).to_le_bytes());
        }
        self.prepend(&(items.len() as u32).to_le_bytes());
        self.buf.len()
    }

    pub(super) fn write_opt_uoffset(&mut self, target: Option<usize>) {
        match target {
            Some(off) => {
                let pos = self.buf.len() + 4;
                self.prepend(&((pos - off) as u32).to_le_bytes());
            }
            None => self.prepend(&0u32.to_le_bytes()),
        }
    }

    pub(super) fn reserve_u32(&mut self) -> usize {
        self.prepend(&[0u8; 4]);
        self.buf.len()
    }

    pub(super) fn patch_u32(&mut self, rev_pos: usize, le_bytes: [u8; 4]) {
        let base = rev_pos - 4;
        self.buf[base + 3] = le_bytes[0];
        self.buf[base + 2] = le_bytes[1];
        self.buf[base + 1] = le_bytes[2];
        self.buf[base] = le_bytes[3];
    }

    pub(super) fn finish(mut self) -> Vec<u8> {
        self.buf.reverse();
        self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(buf: &[u8], off: usize) -> u16 {
        u16::from_le_bytes(buf[off..off + 2].try_into().unwrap())
    }

    fn u32_at(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn i32_at(buf: &[u8], off: usize) -> i32 {
        i32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    #[test]
    fn encodes_psec_v1_0_header_and_capabilities() {
        let data = encode_psec(
            &[r"C:\ws".into()],
            &[r"C:\tool".into()],
            &[r"C:\ws\.git".into()],
            NetworkPolicy::Deny,
            PsecVersion::V1_0,
            false,
        );
        assert_eq!(&data[4..8], b"PSEC");
        let root = u32_at(&data, 0) as usize;
        let vt = (root as isize - i32_at(&data, root) as isize) as usize;
        assert_eq!(u16_at(&data, vt), 18);
        assert_eq!(u16_at(&data, vt + 2), 24);
        assert_eq!(u16_at(&data, root + 4), 1);
        assert_eq!(u16_at(&data, root + 6), 0);
        assert!(!data.windows(b"internetClient".len()).any(|w| w == b"internetClient"));

        let allow = encode_psec(
            &[r"C:\ws".into()],
            &[],
            &[],
            NetworkPolicy::Allow,
            PsecVersion::V1_0,
            false,
        );
        assert!(allow.windows(b"internetClient".len()).any(|w| w == b"internetClient"));
        assert!(!allow.windows(b"networkLoopback".len()).any(|w| w == b"networkLoopback"));

        let allow_lm = encode_psec(
            &[r"C:\ws".into()],
            &[],
            &[],
            NetworkPolicy::Allow,
            PsecVersion::V1_0,
            true,
        );
        assert!(
            allow_lm
                .windows(b"internetClient,learningModeLogging".len())
                .any(|w| w == b"internetClient,learningModeLogging")
        );
    }

    #[test]
    fn encodes_psec_v1_1_with_explicit_egress_and_denied_ingress() {
        for (net, expected_egress) in [
            (NetworkPolicy::Deny, FILTER_ACTION_DENY),
            (NetworkPolicy::Allow, FILTER_ACTION_ALLOW),
        ] {
            let data = encode_psec(
                &[r"C:\ws".into()],
                &[r"C:\tool".into()],
                &[r"C:\ws\.git".into()],
                net,
                PsecVersion::V1_1,
                false,
            );
            assert_eq!(&data[4..8], b"PSEC");
            let root = u32_at(&data, 0) as usize;
            assert_eq!(root % 4, 0);
            let vt = (root as isize - i32_at(&data, root) as isize) as usize;
            assert_eq!(u16_at(&data, vt), 20);
            assert_eq!(u16_at(&data, vt + 2), 28);
            assert_eq!(u16_at(&data, root + 4), 1);
            assert_eq!(u16_at(&data, root + 6), 1);

            let net_slot = u16_at(&data, vt + 18) as usize;
            assert_eq!(net_slot, 24);
            let net_field = root + net_slot;
            let net_tbl = net_field + u32_at(&data, net_field) as usize;
            assert_eq!(net_tbl % 4, 0);
            let net_vt = (net_tbl as isize - i32_at(&data, net_tbl) as isize) as usize;
            assert_eq!(u16_at(&data, net_vt), 12);
            assert_eq!(u16_at(&data, net_vt + 2), 12);
            assert_eq!(u16_at(&data, net_vt + 4), 0); // proxy omitted
            assert_eq!(u16_at(&data, net_vt + 8), 0); // allowed_appcontainer_peer omitted

            let egress_field = net_tbl + u16_at(&data, net_vt + 6) as usize;
            let egress_tbl = egress_field + u32_at(&data, egress_field) as usize;
            let egress_vt = (egress_tbl as isize - i32_at(&data, egress_tbl) as isize) as usize;
            assert_eq!(u16_at(&data, egress_vt), 6);
            assert_eq!(data[egress_tbl + u16_at(&data, egress_vt + 4) as usize], expected_egress);

            let ingress_field = net_tbl + u16_at(&data, net_vt + 10) as usize;
            let ingress_tbl = ingress_field + u32_at(&data, ingress_field) as usize;
            let ingress_vt = (ingress_tbl as isize - i32_at(&data, ingress_tbl) as isize) as usize;
            assert_eq!(u16_at(&data, ingress_vt), 8);
            assert_eq!(
                data[ingress_tbl + u16_at(&data, ingress_vt + 4) as usize],
                FILTER_ACTION_DENY
            );
            assert_eq!(
                data[ingress_tbl + u16_at(&data, ingress_vt + 6) as usize],
                FILTER_ACTION_DENY
            );
        }
    }
}
