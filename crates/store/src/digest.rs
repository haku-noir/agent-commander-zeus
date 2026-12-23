//! 照合値（SHA-256）。

use sha2::{Digest, Sha256};

pub(crate) fn of(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub(crate) fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 小文字の16進で書いた照合値
pub(crate) fn from_hex(text: &str) -> Option<[u8; 32]> {
    let plain = text.len() == 64 && text.bytes().all(|b| b"0123456789abcdef".contains(&b));
    let byte = |at: usize| u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).ok();
    let mut digest = [0; 32];
    for (at, place) in digest.iter_mut().enumerate() {
        *place = plain.then(|| byte(at)).flatten()?;
    }
    Some(digest)
}
