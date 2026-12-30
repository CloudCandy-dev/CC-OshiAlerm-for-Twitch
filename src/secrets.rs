//! 秘密情報（Client Secret・OAuth トークン）の保存
//!
//! Windows DPAPI（CryptProtectData）で現在の Windows ユーザーに紐づけて暗号化し、
//! secrets.dat に保存する。別ユーザー・別 PC では復号できない。

use serde::{Deserialize, Serialize};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

use crate::paths;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Secrets {
    /// APIキー方式の Client Secret
    pub client_secret: String,
    /// ログイン方式のユーザーアクセストークン
    pub access_token: String,
    /// デバイスコード方式で得たリフレッシュトークン（ブラウザ方式では空）
    pub refresh_token: String,
    /// アクセストークンの有効期限（UNIX 秒、0 は不明）
    pub expires_at: i64,
}

impl Secrets {
    pub fn clear_user_token(&mut self) {
        self.access_token.clear();
        self.refresh_token.clear();
        self.expires_at = 0;
    }
}

pub fn load() -> Secrets {
    let Ok(data) = std::fs::read(&paths::get().secrets_file) else {
        return Secrets::default();
    };
    match unprotect(&data).and_then(|plain| serde_json::from_slice(&plain).ok()) {
        Some(s) => s,
        None => {
            log::warn!("secrets.dat を復号できませんでした。再ログイン（または Client Secret の再入力）が必要です");
            Secrets::default()
        }
    }
}

pub fn save(secrets: &Secrets) -> std::io::Result<()> {
    let plain = serde_json::to_vec(secrets).map_err(std::io::Error::other)?;
    let data = protect(&plain).ok_or_else(|| std::io::Error::other("CryptProtectData failed"))?;
    crate::config::write_atomic_bytes(&paths::get().secrets_file, &data)
}

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
}

fn take_blob(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: DPAPI が確保したバッファを長さどおりにコピーしてから LocalFree で解放する
    unsafe {
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        v
    }
}

fn protect(data: &[u8]) -> Option<Vec<u8>> {
    let input = blob(data);
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    // SAFETY: 入出力ブロブは呼び出し中有効
    let ok = unsafe {
        CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
    };
    (ok != 0).then(|| take_blob(out))
}

fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    let input = blob(data);
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    // SAFETY: 入出力ブロブは呼び出し中有効
    let ok = unsafe {
        CryptUnprotectData(&input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
    };
    (ok != 0).then(|| take_blob(out))
}

#[cfg(test)]
mod tests {
    #[test]
    fn dpapi_roundtrip() {
        let data = b"hello secret";
        let enc = super::protect(data).unwrap();
        assert_ne!(enc.as_slice(), data);
        assert_eq!(super::unprotect(&enc).unwrap(), data);
    }
}
