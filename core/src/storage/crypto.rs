use super::*;
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305,
};
#[cfg(windows)]
use std::ptr::{null, null_mut};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};

#[cfg(windows)]
pub fn dpapi(data: &[u8], protect: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // Per-user DPAPI, never machine scope. Both APIs allocate with LocalAlloc.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        ensure!(
            ok != 0 && !out.pbData.is_null(),
            "无法访问 Windows 受保护凭据"
        );
        let value = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(value)
    }
}

pub(super) fn seal(key: &[u8; 32], aad: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    let nonce = rand::random::<[u8; 24]>();
    let encrypted = XChaCha20Poly1305::new(key.into())
        .encrypt((&nonce).into(), Payload { msg: bytes, aad })
        .map_err(|_| anyhow::anyhow!("加密失败"))?;
    Ok([nonce.as_slice(), &encrypted].concat())
}
pub(super) fn unseal(key: &[u8; 32], aad: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(bytes.len() >= 40);
    XChaCha20Poly1305::new(key.into())
        .decrypt(
            bytes[..24].into(),
            Payload {
                msg: &bytes[24..],
                aad,
            },
        )
        .map_err(|_| anyhow::anyhow!("认证失败"))
}
pub(super) fn derive(password: &str, salt: &[u8]) -> Result<[u8; 32]> {
    ensure!((8..=1024).contains(&password.chars().count()));
    let mut key = [0; 32];
    argon2::Argon2::default()
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|_| anyhow::anyhow!("无法生成备份密钥"))?;
    Ok(key)
}
