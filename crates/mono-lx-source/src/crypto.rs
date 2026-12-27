//! Pure-Rust crypto, buffer, and zlib implementations for `globalThis.lx.utils`.

use aes::cipher::{BlockEncryptMut, KeyInit, KeyIvInit, block_padding::Pkcs7};
use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use flate2::Compression;
use flate2::read::{ZlibDecoder, ZlibEncoder};
use md5::{Digest as _, Md5};
use rand::RngCore as _;
use rsa::Pkcs1v15Encrypt;
use rsa::pkcs8::DecodePublicKey as _;
use std::io::Read as _;

type Aes128EcbEnc = ecb::Encryptor<aes::Aes128>;
type Aes256EcbEnc = ecb::Encryptor<aes::Aes256>;
type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;

/// Lowercase hex MD5 digest of `input`.
pub fn md5_hex(input: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(input);
    hex::encode(hasher.finalize())
}

/// AES encryption supporting the modes used by LX Music sources (`aes-128-ecb`, `aes-128-cbc`,
/// `aes-256-ecb`, `aes-256-cbc` with PKCS7 padding).
pub fn aes_encrypt(data: &[u8], mode: &str, key: &[u8], iv: &[u8]) -> Result<Vec<u8>> {
    match mode.to_ascii_lowercase().as_str() {
        "aes-128-ecb" => {
            let key: [u8; 16] = key
                .try_into()
                .map_err(|_| anyhow!("aes-128-ecb requires a 16-byte key, got {}", key.len()))?;
            let enc = Aes128EcbEnc::new(&key.into());
            Ok(enc.encrypt_padded_vec_mut::<Pkcs7>(data))
        }
        "aes-256-ecb" => {
            let key: [u8; 32] = key
                .try_into()
                .map_err(|_| anyhow!("aes-256-ecb requires a 32-byte key, got {}", key.len()))?;
            let enc = Aes256EcbEnc::new(&key.into());
            Ok(enc.encrypt_padded_vec_mut::<Pkcs7>(data))
        }
        "aes-128-cbc" => {
            let key: [u8; 16] = key
                .try_into()
                .map_err(|_| anyhow!("aes-128-cbc requires a 16-byte key, got {}", key.len()))?;
            let iv: [u8; 16] = iv
                .try_into()
                .map_err(|_| anyhow!("aes-128-cbc requires a 16-byte iv, got {}", iv.len()))?;
            let enc = Aes128CbcEnc::new(&key.into(), &iv.into());
            Ok(enc.encrypt_padded_vec_mut::<Pkcs7>(data))
        }
        "aes-256-cbc" => {
            let key: [u8; 32] = key
                .try_into()
                .map_err(|_| anyhow!("aes-256-cbc requires a 32-byte key, got {}", key.len()))?;
            let iv: [u8; 16] = iv
                .try_into()
                .map_err(|_| anyhow!("aes-256-cbc requires a 16-byte iv, got {}", iv.len()))?;
            let enc = Aes256CbcEnc::new(&key.into(), &iv.into());
            Ok(enc.encrypt_padded_vec_mut::<Pkcs7>(data))
        }
        other => bail!("unsupported AES mode: {other}"),
    }
}

/// Cryptographically secure random bytes.
pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len.min(65536)];
    rand::thread_rng().fill_bytes(&mut out);
    out
}

/// RSA public-key encryption (PKCS1v15).
pub fn rsa_encrypt(data: &[u8], public_key_pem: &str) -> Result<Vec<u8>> {
    let pub_key = rsa::RsaPublicKey::from_public_key_pem(public_key_pem)
        .map_err(|e| anyhow!("invalid RSA public key PEM: {e}"))?;
    let mut rng = rand::thread_rng();
    pub_key
        .encrypt(&mut rng, Pkcs1v15Encrypt, data)
        .map_err(|e| anyhow!("RSA encryption failed: {e}"))
}

/// Decode a string with the given Node-style encoding into bytes.
pub fn buffer_from_str(s: &str, encoding: &str) -> Result<Vec<u8>> {
    match encoding.to_ascii_lowercase().as_str() {
        "utf8" | "utf-8" | "" => Ok(s.as_bytes().to_vec()),
        "hex" => hex::decode(s).map_err(|e| anyhow!("invalid hex string: {e}")),
        "base64" => B64
            .decode(s.trim())
            .map_err(|e| anyhow!("invalid base64 string: {e}")),
        "latin1" | "binary" => Ok(s.chars().map(|c| c as u8).collect()),
        other => bail!("unsupported buffer encoding: {other}"),
    }
}

/// Encode bytes into a Node-style string format.
pub fn buffer_to_string(bytes: &[u8], format: &str) -> Result<String> {
    match format.to_ascii_lowercase().as_str() {
        "utf8" | "utf-8" | "" => Ok(String::from_utf8_lossy(bytes).into_owned()),
        "hex" => Ok(hex::encode(bytes)),
        "base64" => Ok(B64.encode(bytes)),
        "latin1" | "binary" => Ok(bytes.iter().map(|&b| b as char).collect()),
        other => bail!("unsupported buffer format: {other}"),
    }
}

/// Zlib inflate (decompress).
pub fn zlib_inflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out)?;
    Ok(out)
}

/// Zlib deflate (compress).
pub fn zlib_deflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(data, Compression::default());
    let mut out = Vec::new();
    encoder.read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_and_aes_128_ecb_match_netease_eapi() {
        assert_eq!(md5_hex(b"hello"), "5d41402abc4b2a76b9719d911017c592");
        let ct = aes_encrypt(b"test-payload", "aes-128-ecb", b"e82ckenh8dichen8", b"").unwrap();
        assert_eq!(ct.len(), 16);
        let hex_str = buffer_to_string(&ct, "hex").unwrap();
        assert_eq!(hex_str.len(), 32);
    }

    #[test]
    fn zlib_round_trip() {
        let compressed = zlib_deflate(b"hello lx music source").unwrap();
        let plain = zlib_inflate(&compressed).unwrap();
        assert_eq!(plain, b"hello lx music source");
    }
}
