
use windows::Win32::Globalization::{GetOEMCP, MB_PRECOMPOSED, MultiByteToWideChar};
use windows::Win32::System::Console::SetConsoleOutputCP;

pub fn enable_utf8_console() {
    unsafe {
        let _ = SetConsoleOutputCP(65001);
    }
}

pub fn decode_console_bytes(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let cp = unsafe { GetOEMCP() };
    let needed = unsafe { MultiByteToWideChar(cp, MB_PRECOMPOSED, bytes, None) };
    if needed <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut wide = vec![0u16; needed as usize];
    let written = unsafe { MultiByteToWideChar(cp, MB_PRECOMPOSED, bytes, Some(&mut wide)) };
    if written <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    String::from_utf16_lossy(&wide[..written as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_passthrough() {
        assert_eq!(decode_console_bytes("拒绝访问".as_bytes()), "拒绝访问");
    }

    #[test]
    fn oem_gbk_roundtrip() {

        let cp = unsafe { GetOEMCP() };
        if cp != 936 {
            return;
        }
        let src: Vec<u16> = "拒绝访问".encode_utf16().collect();
        let mut gbk = [0u8; 32];
        let n = unsafe {
            windows::Win32::Globalization::WideCharToMultiByte(
                936,
                0,
                &src,
                Some(&mut gbk),
                windows::core::PCSTR::null(),
                None,
            )
        };
        assert!(n > 0);
        assert_eq!(decode_console_bytes(&gbk[..n as usize]), "拒绝访问");
    }
}
