//! Request signing (`zzcSign`) and Tencent login token helpers (`hash33`, `g_tk`).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha1::{Digest, Sha1};

const PART_1_INDEXES: [usize; 8] = [23, 14, 6, 36, 16, 40, 7, 19];
const PART_2_INDEXES: [usize; 8] = [16, 1, 32, 12, 19, 27, 8, 5];
const SCRAMBLE_VALUES: [u8; 20] = [
    89, 39, 179, 150, 218, 82, 58, 252, 177, 52, 186, 123, 120, 64, 242, 133, 143, 161, 121, 179,
];

/// Generate QQ Music web `zzc` signature for a `musicu.fcg` JSON payload.
pub fn zzc_sign(payload: &str) -> String {
    let digest = Sha1::digest(payload.as_bytes());
    let hex_upper = hex::encode_upper(digest);
    let hex_bytes = hex_upper.as_bytes();

    let mut part1 = String::with_capacity(8);
    for &idx in &PART_1_INDEXES {
        if let Some(&b) = hex_bytes.get(idx) {
            part1.push(b as char);
        }
    }

    let mut part2 = String::with_capacity(8);
    for &idx in &PART_2_INDEXES {
        if let Some(&b) = hex_bytes.get(idx) {
            part2.push(b as char);
        }
    }

    let mut scrambled = [0u8; 20];
    for i in 0..20 {
        scrambled[i] = SCRAMBLE_VALUES[i] ^ digest[i];
    }
    let mid: String = STANDARD
        .encode(scrambled)
        .chars()
        .filter(|c| !matches!(c, '/' | '+' | '='))
        .collect();

    format!("zzc{part1}{mid}{part2}").to_ascii_lowercase()
}

/// `ptqrtoken` hash from `qrsig` cookie.
pub fn hash33(s: &str) -> u32 {
    let mut e: u32 = 0;
    for b in s.bytes() {
        e = e.wrapping_add(e << 5).wrapping_add(u32::from(b));
    }
    e & 0x7fff_ffff
}

/// Standard QQ `g_tk` from `p_skey` / `skey`.
pub fn g_tk(skey: &str) -> u32 {
    let mut h: u32 = 5381;
    for b in skey.bytes() {
        h = h.wrapping_add(h << 5).wrapping_add(u32::from(b));
    }
    h & 0x7fff_ffff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zzc_sign_format() {
        let sig = zzc_sign(r#"{"comm":{"ct":24,"cv":0}}"#);
        assert!(sig.starts_with("zzc"));
        assert!(sig.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_eq!(sig, sig.to_ascii_lowercase());
    }

    #[test]
    fn hash33_and_gtk_work() {
        assert_eq!(hash33("abc"), 108_966);
        assert_eq!(g_tk(""), 5381);
    }
}
