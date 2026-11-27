//! Encryption for the current Windows user (DPAPI): what the launcher keeps on disk that only this user may read back.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

/// `plain` sealed for the current user under `entropy`, which ties the blob to one use; None if Windows refuses.
pub fn protect(plain: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
    let input = blob(plain);
    let entropy = blob(entropy);
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: every pointer refers to a live blob for the duration of the call; no prompt can be shown.
    let ok = unsafe {
        CryptProtectData(
            &input,
            null(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    (ok != 0).then(|| take(out))
}

/// What `protect` sealed under the same `entropy`; None for another user's blob, another entropy or a broken one.
pub fn unprotect(sealed: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
    let input = blob(sealed);
    let entropy = blob(entropy);
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: as in `protect`.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            null_mut(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    (ok != 0).then(|| take(out))
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    }
}

// Copies DPAPI's output, zeroes it (a decrypted secret must not stay in freed memory) and frees it.
fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: DPAPI returned `cbData` bytes at `pbData`, allocated with LocalAlloc; they are copied and zeroed before the
    // free, and nothing else refers to them.
    let source = unsafe { std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize) };
    let bytes = source.to_vec();
    for byte in source.iter_mut() {
        // SAFETY: a byte of the live DPAPI buffer.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    // SAFETY: the buffer came from DPAPI and is freed once.
    unsafe { LocalFree(out.pbData.cast()) };
    bytes
}
