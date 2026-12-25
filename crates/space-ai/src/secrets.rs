//! Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`) helper for storing API keys
//! encrypted under the current Windows user account without plaintext secrets on disk.

use anyhow::{Result, bail};

#[cfg(windows)]
pub fn protect_secret(plaintext: &str) -> Result<String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    if plaintext.is_empty() {
        return Ok(String::new());
    }
    let bytes = plaintext.as_bytes();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            null(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        bail!(
            "DPAPI CryptProtectData 失败: {}",
            std::io::Error::last_os_error()
        );
    }
    let encrypted =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let hex = encode_hex(encrypted);
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(format!("dpapi:{hex}"))
}

#[cfg(windows)]
pub fn unprotect_secret(stored: &str) -> Result<String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    if stored.is_empty() {
        return Ok(String::new());
    }
    let Some(hex) = stored.strip_prefix("dpapi:") else {
        bail!("未知凭据格式");
    };
    let bytes = decode_hex(hex)?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        bail!(
            "DPAPI CryptUnprotectData 失败: {}",
            std::io::Error::last_os_error()
        );
    }
    let plain = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let result = String::from_utf8(plain.to_vec())?;
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(result)
}

#[cfg(not(windows))]
pub fn protect_secret(_plaintext: &str) -> Result<String> {
    bail!("仅支持 Windows DPAPI 凭据加密")
}

#[cfg(not(windows))]
pub fn unprotect_secret(_stored: &str) -> Result<String> {
    bail!("仅支持 Windows DPAPI 凭据解密")
}

fn encode_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &b in data {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Result<Vec<u8>> {
    if s.len() % 2 != 0 {
        bail!("十六进制密文长度非法");
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => bail!("非法十六进制字符"),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip_encrypts_and_decrypts_key() {
        let secret = "sk-spacecleaner-dpapi-test-key-123456";
        let protected = protect_secret(secret).expect("protect");
        assert!(protected.starts_with("dpapi:"));
        assert!(!protected.contains(secret));
        let restored = unprotect_secret(&protected).expect("unprotect");
        assert_eq!(restored, secret);
    }
}
