//! On-the-fly stream decryption and container header-offset stripping.
//!
//! Wraps any `Read + Seek` source (progressive HTTP stream or local cached file)
//! so encrypted CDN streams (e.g. Spotify AES-128-CTR Ogg Vorbis with a 167-byte
//! custom metadata header) flow through `mono-audio`'s standard decoder, cache,
//! EQ, ReplayGain, speed, gapless/crossfade, and output pipeline transparently.

use std::io::{self, Read, Seek, SeekFrom};

use aes::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use mono_core::StreamDecrypt;

type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

pub struct DecryptSubfile<R> {
    inner: R,
    cipher: Option<Aes128Ctr>,
    body_offset: u64,
    /// Logical byte position (`0` corresponds to raw offset `body_offset`).
    pos: u64,
}

impl<R: Read + Seek> DecryptSubfile<R> {
    pub fn new(mut inner: R, decrypt: Option<StreamDecrypt>, body_offset: u64) -> io::Result<Self> {
        let mut cipher = match decrypt {
            Some(StreamDecrypt::Aes128Ctr { key, iv }) => {
                Some(Aes128Ctr::new_from_slices(&key, &iv).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("invalid AES key/iv: {e}"),
                    )
                })?)
            }
            None => None,
        };
        if body_offset > 0 {
            let raw = inner.seek(SeekFrom::Start(body_offset))?;
            if let Some(c) = cipher.as_mut() {
                c.seek(raw);
            }
        }
        Ok(Self {
            inner,
            cipher,
            body_offset,
            pos: 0,
        })
    }
}

impl<R: Read> Read for DecryptSubfile<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(c) = self.cipher.as_mut() {
            c.apply_keystream(&mut buf[..n]);
        }
        self.pos += n as u64;
        Ok(n)
    }
}

impl<R: Read + Seek> Seek for DecryptSubfile<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let raw_target = match pos {
            SeekFrom::Start(off) => self.body_offset.saturating_add(off),
            SeekFrom::Current(delta) => {
                let cur = self.body_offset.saturating_add(self.pos) as i128 + delta as i128;
                if cur < self.body_offset as i128 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "seek before stream start",
                    ));
                }
                cur as u64
            }
            SeekFrom::End(delta) => {
                let raw_end = self.inner.seek(SeekFrom::End(0))?;
                let target = raw_end as i128 + delta as i128;
                if target < self.body_offset as i128 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "seek before stream start",
                    ));
                }
                target as u64
            }
        };
        let raw = self.inner.seek(SeekFrom::Start(raw_target))?;
        if let Some(c) = self.cipher.as_mut() {
            c.seek(raw);
        }
        self.pos = raw.saturating_sub(self.body_offset);
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn aes_ctr_decrypt_and_random_seek_with_body_offset() {
        let key = [0x11u8; 16];
        let iv = [
            0x72, 0xe0, 0x67, 0xfb, 0xdd, 0xcb, 0xcf, 0x77, 0xeb, 0xe8, 0xbc, 0x64, 0x3f, 0x63,
            0x0d, 0x93,
        ];
        let offset = 167u64;
        let mut plaintext = vec![0u8; 1024];
        for (i, b) in plaintext.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(31).wrapping_add(7);
        }

        // Encrypt the full raw stream (including the 167-byte custom header).
        let mut ciphertext = plaintext.clone();
        let mut enc = Aes128Ctr::new_from_slices(&key, &iv).unwrap();
        enc.apply_keystream(&mut ciphertext);

        let decrypt = Some(StreamDecrypt::Aes128Ctr { key, iv });
        let mut reader = DecryptSubfile::new(Cursor::new(ciphertext), decrypt, offset).unwrap();

        // Sequential read matches plaintext[167..].
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, &plaintext[offset as usize..]);

        // Random mid-block seek (not aligned to 16-byte AES block).
        let pos = reader.seek(SeekFrom::Start(37)).unwrap();
        assert_eq!(pos, 37);
        let mut slice = [0u8; 53];
        reader.read_exact(&mut slice).unwrap();
        assert_eq!(
            &slice[..],
            &plaintext[offset as usize + 37..offset as usize + 90]
        );

        // Relative seek backwards.
        let pos = reader.seek(SeekFrom::Current(-20)).unwrap();
        assert_eq!(pos, 70);
        let mut tail = [0u8; 16];
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(
            &tail[..],
            &plaintext[offset as usize + 70..offset as usize + 86]
        );

        // SeekFrom::End.
        let pos = reader.seek(SeekFrom::End(-10)).unwrap();
        assert_eq!(pos, plaintext.len() as u64 - offset - 10);
        let mut last = [0u8; 10];
        reader.read_exact(&mut last).unwrap();
        assert_eq!(&last[..], &plaintext[plaintext.len() - 10..]);

        // Seeking before body_offset fails.
        assert!(reader.seek(SeekFrom::Current(-10_000)).is_err());
    }
}
