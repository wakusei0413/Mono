//! QQ Music QRC (word-by-word lyric) decryption.
//!
//! QQ Music encrypts QRC lyrics with a historical port of Brad Conte's DES
//! implementation in 3DES-ECB mode (key `!@#)(*$%123ZXC!@!@#)(NHL`), followed by
//! zlib compression. Standard 3DES libraries cannot decrypt it because of three
//! quirks in Tencent's binary:
//! 1. Input/key 32-bit halves are read in little-endian byte order (`BITNUM`).
//! 2. Two typo'd entries in `SBOX2` and `SBOX4`.
//! 3. `key_compression[j] - 27` (instead of `- 28`) in `des_key_setup`.

use std::io::Read as _;

use anyhow::{Context as _, Result, bail};
use flate2::read::ZlibDecoder;

const QRC_KEY: &[u8; 24] = b"!@#)(*$%123ZXC!@!@#)(NHL";

/// Decrypt a hex-encoded QRC payload returned by `GetPlayLyricInfo` into UTF-8 XML/text.
pub fn decrypt_qrc_hex(hex_str: &str) -> Result<String> {
    let trimmed = hex_str.trim();
    if trimmed.is_empty() {
        bail!("empty QRC payload");
    }
    let mut data = hex::decode(trimmed).context("invalid QRC hex")?;
    if data.len() < 8 || !data.len().is_multiple_of(8) {
        bail!("unexpected QRC byte length {}", data.len());
    }

    let schedule = three_des_key_setup(QRC_KEY, false);
    for block in data.chunks_exact_mut(8) {
        let mut out = [0u8; 8];
        three_des_crypt(block, &mut out, &schedule);
        block.copy_from_slice(&out);
    }

    let mut decoder = ZlibDecoder::new(data.as_slice());
    let mut inflated = Vec::new();
    decoder
        .read_to_end(&mut inflated)
        .context("QRC zlib inflate failed")?;

    let text = String::from_utf8(inflated).context("QRC text is not valid UTF-8")?;
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

// ------------------------------------------------------------------ Tencent DES

#[inline]
fn bitnum(a: &[u8], b: usize, c: u32) -> u32 {
    let byte = a[(b / 32) * 4 + 3 - (b % 32) / 8];
    (((byte >> (7 - (b % 8))) & 0x01) as u32) << c
}

#[inline]
fn bitnum_intr(a: u32, b: usize, c: u32) -> u32 {
    ((a >> (31 - b)) & 1) << c
}

#[inline]
fn bitnum_intl(a: u32, b: u32, c: u32) -> u32 {
    ((a.wrapping_shl(b)) & 0x8000_0000) >> c
}

#[inline]
fn sbox_bit(a: u8) -> usize {
    (((a & 0x20) | ((a & 0x1f) >> 1) | ((a & 0x01) << 4)) & 0x3f) as usize
}

#[rustfmt::skip]
const SBOX1: [u32; 64] = [
    14,  4, 13,  1,  2, 15, 11,  8,  3, 10,  6, 12,  5,  9,  0,  7,
     0, 15,  7,  4, 14,  2, 13,  1, 10,  6, 12, 11,  9,  5,  3,  8,
     4,  1, 14,  8, 13,  6,  2, 11, 15, 12,  9,  7,  3, 10,  5,  0,
    15, 12,  8,  2,  4,  9,  1,  7,  5, 11,  3, 14, 10,  0,  6, 13,
];
#[rustfmt::skip]
const SBOX2: [u32; 64] = [
    15,  1,  8, 14,  6, 11,  3,  4,  9,  7,  2, 13, 12,  0,  5, 10,
     3, 13,  4,  7, 15,  2,  8, 15, 12,  0,  1, 10,  6,  9, 11,  5,
     0, 14,  7, 11, 10,  4, 13,  1,  5,  8, 12,  6,  9,  3,  2, 15,
    13,  8, 10,  1,  3, 15,  4,  2, 11,  6,  7, 12,  0,  5, 14,  9,
];
#[rustfmt::skip]
const SBOX3: [u32; 64] = [
    10,  0,  9, 14,  6,  3, 15,  5,  1, 13, 12,  7, 11,  4,  2,  8,
    13,  7,  0,  9,  3,  4,  6, 10,  2,  8,  5, 14, 12, 11, 15,  1,
    13,  6,  4,  9,  8, 15,  3,  0, 11,  1,  2, 12,  5, 10, 14,  7,
     1, 10, 13,  0,  6,  9,  8,  7,  4, 15, 14,  3, 11,  5,  2, 12,
];
#[rustfmt::skip]
const SBOX4: [u32; 64] = [
     7, 13, 14,  3,  0,  6,  9, 10,  1,  2,  8,  5, 11, 12,  4, 15,
    13,  8, 11,  5,  6, 15,  0,  3,  4,  7,  2, 12,  1, 10, 14,  9,
    10,  6,  9,  0, 12, 11,  7, 13, 15,  1,  3, 14,  5,  2,  8,  4,
     3, 15,  0,  6, 10, 10, 13,  8,  9,  4,  5, 11, 12,  7,  2, 14,
];
#[rustfmt::skip]
const SBOX5: [u32; 64] = [
     2, 12,  4,  1,  7, 10, 11,  6,  8,  5,  3, 15, 13,  0, 14,  9,
    14, 11,  2, 12,  4,  7, 13,  1,  5,  0, 15, 10,  3,  9,  8,  6,
     4,  2,  1, 11, 10, 13,  7,  8, 15,  9, 12,  5,  6,  3,  0, 14,
    11,  8, 12,  7,  1, 14,  2, 13,  6, 15,  0,  9, 10,  4,  5,  3,
];
#[rustfmt::skip]
const SBOX6: [u32; 64] = [
    12,  1, 10, 15,  9,  2,  6,  8,  0, 13,  3,  4, 14,  7,  5, 11,
    10, 15,  4,  2,  7, 12,  9,  5,  6,  1, 13, 14,  0, 11,  3,  8,
     9, 14, 15,  5,  2,  8, 12,  3,  7,  0,  4, 10,  1, 13, 11,  6,
     4,  3,  2, 12,  9,  5, 15, 10, 11, 14,  1,  7,  6,  0,  8, 13,
];
#[rustfmt::skip]
const SBOX7: [u32; 64] = [
     4, 11,  2, 14, 15,  0,  8, 13,  3, 12,  9,  7,  5, 10,  6,  1,
    13,  0, 11,  7,  4,  9,  1, 10, 14,  3,  5, 12,  2, 15,  8,  6,
     1,  4, 11, 13, 12,  3,  7, 14, 10, 15,  6,  8,  0,  5,  9,  2,
     6, 11, 13,  8,  1,  4, 10,  7,  9,  5,  0, 15, 14,  2,  3, 12,
];
#[rustfmt::skip]
const SBOX8: [u32; 64] = [
    13,  2,  8,  4,  6, 15, 11,  1, 10,  9,  3, 14,  5,  0, 12,  7,
     1, 15, 13,  8, 10,  3,  7,  4, 12,  5,  6, 11,  0, 14,  9,  2,
     7, 11,  4,  1,  9, 12, 14,  2,  0,  6, 10, 13, 15,  3,  5,  8,
     2,  1, 14,  7,  4, 10,  8, 13, 15, 12,  9,  0,  3,  5,  6, 11,
];

fn ip(input: &[u8]) -> [u32; 2] {
    let s0 = bitnum(input, 57, 31)
        | bitnum(input, 49, 30)
        | bitnum(input, 41, 29)
        | bitnum(input, 33, 28)
        | bitnum(input, 25, 27)
        | bitnum(input, 17, 26)
        | bitnum(input, 9, 25)
        | bitnum(input, 1, 24)
        | bitnum(input, 59, 23)
        | bitnum(input, 51, 22)
        | bitnum(input, 43, 21)
        | bitnum(input, 35, 20)
        | bitnum(input, 27, 19)
        | bitnum(input, 19, 18)
        | bitnum(input, 11, 17)
        | bitnum(input, 3, 16)
        | bitnum(input, 61, 15)
        | bitnum(input, 53, 14)
        | bitnum(input, 45, 13)
        | bitnum(input, 37, 12)
        | bitnum(input, 29, 11)
        | bitnum(input, 21, 10)
        | bitnum(input, 13, 9)
        | bitnum(input, 5, 8)
        | bitnum(input, 63, 7)
        | bitnum(input, 55, 6)
        | bitnum(input, 47, 5)
        | bitnum(input, 39, 4)
        | bitnum(input, 31, 3)
        | bitnum(input, 23, 2)
        | bitnum(input, 15, 1)
        | bitnum(input, 7, 0);

    let s1 = bitnum(input, 56, 31)
        | bitnum(input, 48, 30)
        | bitnum(input, 40, 29)
        | bitnum(input, 32, 28)
        | bitnum(input, 24, 27)
        | bitnum(input, 16, 26)
        | bitnum(input, 8, 25)
        | bitnum(input, 0, 24)
        | bitnum(input, 58, 23)
        | bitnum(input, 50, 22)
        | bitnum(input, 42, 21)
        | bitnum(input, 34, 20)
        | bitnum(input, 26, 19)
        | bitnum(input, 18, 18)
        | bitnum(input, 10, 17)
        | bitnum(input, 2, 16)
        | bitnum(input, 60, 15)
        | bitnum(input, 52, 14)
        | bitnum(input, 44, 13)
        | bitnum(input, 36, 12)
        | bitnum(input, 28, 11)
        | bitnum(input, 20, 10)
        | bitnum(input, 12, 9)
        | bitnum(input, 4, 8)
        | bitnum(input, 62, 7)
        | bitnum(input, 54, 6)
        | bitnum(input, 46, 5)
        | bitnum(input, 38, 4)
        | bitnum(input, 30, 3)
        | bitnum(input, 22, 2)
        | bitnum(input, 14, 1)
        | bitnum(input, 6, 0);

    [s0, s1]
}

fn inv_ip(state: [u32; 2], out: &mut [u8; 8]) {
    let pack = |bit: usize| -> u8 {
        (bitnum_intr(state[1], bit, 7)
            | bitnum_intr(state[0], bit, 6)
            | bitnum_intr(state[1], bit + 8, 5)
            | bitnum_intr(state[0], bit + 8, 4)
            | bitnum_intr(state[1], bit + 16, 3)
            | bitnum_intr(state[0], bit + 16, 2)
            | bitnum_intr(state[1], bit + 24, 1)
            | bitnum_intr(state[0], bit + 24, 0)) as u8
    };
    out[3] = pack(7);
    out[2] = pack(6);
    out[1] = pack(5);
    out[0] = pack(4);
    out[7] = pack(3);
    out[6] = pack(2);
    out[5] = pack(1);
    out[4] = pack(0);
}

fn feistel(mut state: u32, key: &[u8; 6]) -> u32 {
    let t1 = bitnum_intl(state, 31, 0)
        | ((state & 0xf000_0000) >> 1)
        | bitnum_intl(state, 4, 5)
        | bitnum_intl(state, 3, 6)
        | ((state & 0x0f00_0000) >> 3)
        | bitnum_intl(state, 8, 11)
        | bitnum_intl(state, 7, 12)
        | ((state & 0x00f0_0000) >> 5)
        | bitnum_intl(state, 12, 17)
        | bitnum_intl(state, 11, 18)
        | ((state & 0x000f_0000) >> 7)
        | bitnum_intl(state, 16, 23);

    let t2 = bitnum_intl(state, 15, 0)
        | ((state & 0x0000_f000) << 15)
        | bitnum_intl(state, 20, 5)
        | bitnum_intl(state, 19, 6)
        | ((state & 0x0000_0f00) << 13)
        | bitnum_intl(state, 24, 11)
        | bitnum_intl(state, 23, 12)
        | ((state & 0x0000_00f0) << 11)
        | bitnum_intl(state, 28, 17)
        | bitnum_intl(state, 27, 18)
        | ((state & 0x0000_000f) << 9)
        | bitnum_intl(state, 0, 23);

    let mut lrg = [
        ((t1 >> 24) & 0xff) as u8 ^ key[0],
        ((t1 >> 16) & 0xff) as u8 ^ key[1],
        ((t1 >> 8) & 0xff) as u8 ^ key[2],
        ((t2 >> 24) & 0xff) as u8 ^ key[3],
        ((t2 >> 16) & 0xff) as u8 ^ key[4],
        ((t2 >> 8) & 0xff) as u8 ^ key[5],
    ];
    let _ = &mut lrg;

    state = (SBOX1[sbox_bit(lrg[0] >> 2)] << 28)
        | (SBOX2[sbox_bit(((lrg[0] & 0x03) << 4) | (lrg[1] >> 4))] << 24)
        | (SBOX3[sbox_bit(((lrg[1] & 0x0f) << 2) | (lrg[2] >> 6))] << 20)
        | (SBOX4[sbox_bit(lrg[2] & 0x3f)] << 16)
        | (SBOX5[sbox_bit(lrg[3] >> 2)] << 12)
        | (SBOX6[sbox_bit(((lrg[3] & 0x03) << 4) | (lrg[4] >> 4))] << 8)
        | (SBOX7[sbox_bit(((lrg[4] & 0x0f) << 2) | (lrg[5] >> 6))] << 4)
        | SBOX8[sbox_bit(lrg[5] & 0x3f)];

    bitnum_intl(state, 15, 0)
        | bitnum_intl(state, 6, 1)
        | bitnum_intl(state, 19, 2)
        | bitnum_intl(state, 20, 3)
        | bitnum_intl(state, 28, 4)
        | bitnum_intl(state, 11, 5)
        | bitnum_intl(state, 27, 6)
        | bitnum_intl(state, 16, 7)
        | bitnum_intl(state, 0, 8)
        | bitnum_intl(state, 14, 9)
        | bitnum_intl(state, 22, 10)
        | bitnum_intl(state, 25, 11)
        | bitnum_intl(state, 4, 12)
        | bitnum_intl(state, 17, 13)
        | bitnum_intl(state, 30, 14)
        | bitnum_intl(state, 9, 15)
        | bitnum_intl(state, 1, 16)
        | bitnum_intl(state, 7, 17)
        | bitnum_intl(state, 23, 18)
        | bitnum_intl(state, 13, 19)
        | bitnum_intl(state, 31, 20)
        | bitnum_intl(state, 26, 21)
        | bitnum_intl(state, 2, 22)
        | bitnum_intl(state, 8, 23)
        | bitnum_intl(state, 18, 24)
        | bitnum_intl(state, 12, 25)
        | bitnum_intl(state, 29, 26)
        | bitnum_intl(state, 5, 27)
        | bitnum_intl(state, 21, 28)
        | bitnum_intl(state, 10, 29)
        | bitnum_intl(state, 3, 30)
        | bitnum_intl(state, 24, 31)
}

fn des_key_setup(key: &[u8], encrypt: bool) -> [[u8; 6]; 16] {
    const RND_SHIFT: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
    #[rustfmt::skip]
    const PERM_C: [usize; 28] = [
        56, 48, 40, 32, 24, 16,  8,  0, 57, 49, 41, 33, 25, 17,
         9,  1, 58, 50, 42, 34, 26, 18, 10,  2, 59, 51, 43, 35,
    ];
    #[rustfmt::skip]
    const PERM_D: [usize; 28] = [
        62, 54, 46, 38, 30, 22, 14,  6, 61, 53, 45, 37, 29, 21,
        13,  5, 60, 52, 44, 36, 28, 20, 12,  4, 27, 19, 11,  3,
    ];
    #[rustfmt::skip]
    const COMPRESSION: [usize; 48] = [
        13, 16, 10, 23,  0,  4,  2, 27, 14,  5, 20,  9,
        22, 18, 11,  3, 25,  7, 15,  6, 26, 19, 12,  1,
        40, 51, 30, 36, 46, 54, 29, 39, 50, 44, 32, 47,
        43, 48, 38, 55, 33, 52, 45, 41, 49, 35, 28, 31,
    ];

    let mut c = 0u32;
    let mut d = 0u32;
    for (i, &p) in PERM_C.iter().enumerate() {
        c |= bitnum(key, p, (31 - i) as u32);
    }
    for (i, &p) in PERM_D.iter().enumerate() {
        d |= bitnum(key, p, (31 - i) as u32);
    }

    let mut schedule = [[0u8; 6]; 16];
    for (i, &shift) in RND_SHIFT.iter().enumerate() {
        c = ((c << shift) | (c >> (28 - shift))) & 0xffff_fff0;
        d = ((d << shift) | (d >> (28 - shift))) & 0xffff_fff0;
        let to_gen = if encrypt { i } else { 15 - i };
        for j in 0..24 {
            schedule[to_gen][j / 8] |= bitnum_intr(c, COMPRESSION[j], (7 - (j % 8)) as u32) as u8;
        }
        for j in 24..48 {
            schedule[to_gen][j / 8] |=
                bitnum_intr(d, COMPRESSION[j] - 27, (7 - (j % 8)) as u32) as u8;
        }
    }
    schedule
}

fn des_crypt(input: &[u8], out: &mut [u8; 8], key: &[[u8; 6]; 16]) {
    let mut state = ip(input);
    for round_key in &key[..15] {
        let t = state[1];
        state[1] = feistel(state[1], round_key) ^ state[0];
        state[0] = t;
    }
    state[0] ^= feistel(state[1], &key[15]);
    inv_ip(state, out);
}

fn three_des_key_setup(key: &[u8; 24], encrypt: bool) -> [[[u8; 6]; 16]; 3] {
    if encrypt {
        [
            des_key_setup(&key[0..8], true),
            des_key_setup(&key[8..16], false),
            des_key_setup(&key[16..24], true),
        ]
    } else {
        [
            des_key_setup(&key[16..24], false),
            des_key_setup(&key[8..16], true),
            des_key_setup(&key[0..8], false),
        ]
    }
}

fn three_des_crypt(input: &[u8], out: &mut [u8; 8], keys: &[[[u8; 6]; 16]; 3]) {
    let mut tmp = [0u8; 8];
    des_crypt(input, &mut tmp, &keys[0]);
    let mut tmp2 = [0u8; 8];
    des_crypt(&tmp, &mut tmp2, &keys[1]);
    des_crypt(&tmp2, out, &keys[2]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_live_qrc_prefix_to_zlib_header() {
        // First 8 bytes of a real GetPlayLyricInfo QRC response for 晴天.
        let ct = hex::decode("E5D94A70C91F7022").unwrap();
        let schedule = three_des_key_setup(QRC_KEY, false);
        let mut out = [0u8; 8];
        three_des_crypt(&ct, &mut out, &schedule);
        // Must start with zlib header (0x78 0x9C or 0x78 0xDA or 0x78 0x01).
        assert_eq!(out[0], 0x78, "unexpected first byte: {:02x?}", out);
        assert!(
            matches!(out[1], 0x01 | 0x5E | 0x9C | 0xDA),
            "unexpected zlib flags byte: {:02x?}",
            out
        );
    }

    #[test]
    fn round_trip_encrypt_decrypt() {
        let enc = three_des_key_setup(QRC_KEY, true);
        let dec = three_des_key_setup(QRC_KEY, false);
        let plain = *b"HelloQRC";
        let mut ct = [0u8; 8];
        let mut pt = [0u8; 8];
        three_des_crypt(&plain, &mut ct, &enc);
        three_des_crypt(&ct, &mut pt, &dec);
        assert_eq!(pt, plain);
    }
}
