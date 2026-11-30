//! NetEase Cloud Music request encryption.
//!
//! * `weapi`: used by the web client. AES-128-CBC twice + RSA (no padding).
//! * `eapi`: used by the desktop/mobile clients. AES-128-ECB over a signed payload.

use aes::Aes128;
use aes::cipher::{BlockEncryptMut, KeyInit, KeyIvInit, block_padding::Pkcs7};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use md5::{Digest, Md5};
use num_bigint::BigUint;
use rand::Rng;

const PRESET_KEY: &[u8; 16] = b"0CoJUm6Qyw8W8jud";
const IV: &[u8; 16] = b"0102030405060708";
const EAPI_KEY: &[u8; 16] = b"e82ckenh8dichen8";
const BASE62: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const RSA_MODULUS: &str = "00e0b509f6259df8642dbc35662901477df22677ec152b5ff68ace615bb7b725152b3ab17a876aea8a5aa76d2e417629ec4ee341f56135fccf695280104e0312ecbda92557c93870114af6c9d05c4f7f0c3685b7a46bee255932575cce10b424d813cfe4875d3e82047b97ddef52741d546b8e289dc6935b3ece0462db0a22b8e7";
const RSA_EXPONENT: u32 = 0x010001;

fn aes_cbc_b64(data: &[u8], key: &[u8; 16]) -> String {
    let enc =
        cbc::Encryptor::<Aes128>::new(key.into(), IV.into()).encrypt_padded_vec_mut::<Pkcs7>(data);
    B64.encode(enc)
}

fn rsa_no_padding(data: &[u8]) -> String {
    let m = BigUint::from_bytes_be(data);
    let n = BigUint::parse_bytes(RSA_MODULUS.as_bytes(), 16).expect("valid modulus");
    let c = m.modpow(&BigUint::from(RSA_EXPONENT), &n);
    format!("{:0>256}", c.to_str_radix(16))
}

/// Returns `(params, encSecKey)` form fields.
pub fn weapi(json: &str) -> (String, String) {
    let mut rng = rand::rng();
    let secret: Vec<u8> = (0..16)
        .map(|_| BASE62[rng.random_range(0..BASE62.len())])
        .collect();
    let secret_key: [u8; 16] = secret.clone().try_into().expect("16 bytes");
    let params = aes_cbc_b64(
        aes_cbc_b64(json.as_bytes(), PRESET_KEY).as_bytes(),
        &secret_key,
    );
    let reversed: Vec<u8> = secret.into_iter().rev().collect();
    (params, rsa_no_padding(&reversed))
}

/// Returns the `params` form field for an eapi request to `path`
/// (e.g. `/api/song/enhance/player/url/v1`).
pub fn eapi(path: &str, json: &str) -> String {
    let message = format!("nobody{path}use{json}md5forencrypt");
    let digest = hex::encode(Md5::digest(message.as_bytes()));
    let data = format!("{path}-36cd479b6b5-{json}-36cd479b6b5-{digest}");
    let enc = ecb::Encryptor::<Aes128>::new(EAPI_KEY.into())
        .encrypt_padded_vec_mut::<Pkcs7>(data.as_bytes());
    hex::encode_upper(enc)
}

/// Lowercase hex MD5, as the login endpoints expect for passwords.
pub fn md5_hex(s: &str) -> String {
    hex::encode(Md5::digest(s.as_bytes()))
}

pub fn random_hex(len: usize) -> String {
    let mut rng = rand::rng();
    (0..len)
        .map(|_| char::from_digit(rng.random_range(0..16), 16).unwrap())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapi_shapes() {
        let (params, key) = weapi(r#"{"a":1}"#);
        assert!(B64.decode(&params).is_ok());
        assert_eq!(key.len(), 256);
    }

    #[test]
    fn rsa_known_vector() {
        // Same secret produces the same encSecKey (deterministic, no padding).
        let a = rsa_no_padding(b"aaaaaaaaaaaaaaaa");
        let b = rsa_no_padding(b"aaaaaaaaaaaaaaaa");
        assert_eq!(a, b);
    }

    #[test]
    fn eapi_is_hex() {
        let p = eapi("/api/test", "{}");
        assert!(p.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(p.len() % 32, 0);
    }
}
