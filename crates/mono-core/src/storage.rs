//! Data directory resolution and small JSON file helpers (used for provider
//! session files and sidecars; structured local-first data lives in `db`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use serde::{Serialize, de::DeserializeOwned};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// `%APPDATA%\Mono` (or the platform config dir). `MONO_DATA_DIR` overrides
/// it, so a development instance can run next to the user's own.
pub fn data_dir() -> PathBuf {
    let dir = std::env::var_os("MONO_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Mono")
        });
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
    let bytes = std::fs::read(data_dir().join(name)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save<T: Serialize>(name: &str, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_atomic(&data_dir().join(name), &bytes)
}

pub fn remove(name: &str) {
    let _ = std::fs::remove_file(data_dir().join(name));
}

/// Atomically write `bytes` to `path` using a unique sibling temporary file and
/// retrying transient rename collisions (common on Windows when antivirus or
/// Windows Search briefly holds the destination file).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{file_name}.{pid}.{seq}.tmp"));

    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }

    let mut last_err = None;
    for attempt in 0..5u32 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let retryable = matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::AlreadyExists
                );
                last_err = Some(e);
                if !retryable || attempt == 4 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10u64 << attempt));
            }
        }
    }

    let _ = std::fs::remove_file(&tmp);
    Err(last_err
        .unwrap_or_else(|| std::io::Error::other("atomic rename failed"))
        .into())
}

// ------------------------------------------------ protected secret persistence

#[cfg(target_os = "windows")]
#[derive(Serialize, serde::Deserialize)]
struct DpapiEnvelope {
    mono_dpapi_v1: String,
}

/// Save a sensitive string (such as a provider session / cookie payload).
///
/// On Windows, the payload is encrypted for the current OS user via DPAPI
/// (`CryptProtectData`, available from Windows 7 SP1 through Windows 11). On
/// other platforms it is saved with restrictive file permissions (`0o600`).
pub fn save_secret(name: &str, plaintext: &str) -> Result<()> {
    save_secret_at(&data_dir().join(name), plaintext)
}

/// Load a sensitive string saved by [`save_secret`]. Transparently reads legacy
/// plaintext JSON string files so existing sessions survive upgrade without
/// forcing re-login.
pub fn load_secret(name: &str) -> Option<String> {
    load_secret_at(&data_dir().join(name)).map(|(val, _)| val)
}

/// Load a sensitive string and, on Windows, transparently migrate legacy
/// plaintext session files to DPAPI-encrypted storage once (no-op if already
/// protected).
pub fn load_secret_and_migrate(name: &str) -> Option<String> {
    let path = data_dir().join(name);
    let (val, was_legacy_plaintext) = load_secret_at(&path)?;
    #[cfg(target_os = "windows")]
    if was_legacy_plaintext {
        let _ = save_secret_at(&path, &val);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = was_legacy_plaintext;
    Some(val)
}

fn save_secret_at(path: &Path, plaintext: &str) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        match dpapi::protect(plaintext.as_bytes()) {
            Ok(cipher) => {
                let env = DpapiEnvelope {
                    mono_dpapi_v1: hex_encode(&cipher),
                };
                let bytes = serde_json::to_vec_pretty(&env)?;
                return write_atomic(path, &bytes);
            }
            Err(e) => {
                log::warn!(
                    "DPAPI protect failed for {}: {e}; falling back to plain storage",
                    path.display()
                );
            }
        }
    }
    let bytes = serde_json::to_vec_pretty(&plaintext)?;
    write_atomic(path, &bytes)
}

/// Returns `(plaintext, was_legacy_plaintext)`.
fn load_secret_at(path: &Path) -> Option<(String, bool)> {
    let bytes = std::fs::read(path).ok()?;
    #[cfg(target_os = "windows")]
    if let Ok(env) = serde_json::from_slice::<DpapiEnvelope>(&bytes) {
        let cipher = hex_decode(&env.mono_dpapi_v1)?;
        match dpapi::unprotect(&cipher) {
            Ok(plain) => return String::from_utf8(plain).ok().map(|s| (s, false)),
            Err(e) => {
                log::warn!(
                    "DPAPI unprotect failed for {}: {e}; session cannot be decrypted",
                    path.display()
                );
                return None;
            }
        }
    }
    // Backwards-compatible fallback for legacy plaintext JSON session files.
    serde_json::from_slice::<String>(&bytes)
        .ok()
        .map(|s| (s, true))
}

#[cfg(target_os = "windows")]
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(target_os = "windows")]
fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let nibble = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        out.push((nibble(chunk[0])? << 4) | nibble(chunk[1])?);
    }
    Some(out)
}

#[cfg(target_os = "windows")]
mod dpapi {
    use std::ffi::c_void;

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *const c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *const c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let mut input = plain.to_vec();
        let in_blob = DataBlob {
            cb_data: u32::try_from(input.len()).map_err(|_| "payload too large".to_string())?,
            pb_data: if input.is_empty() {
                std::ptr::null_mut()
            } else {
                input.as_mut_ptr()
            },
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let result = unsafe {
            let vec = if out_blob.pb_data.is_null() || out_blob.cb_data == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize).to_vec()
            };
            if !out_blob.pb_data.is_null() {
                LocalFree(out_blob.pb_data.cast());
            }
            vec
        };
        Ok(result)
    }

    pub fn unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
        let mut input = cipher.to_vec();
        let in_blob = DataBlob {
            cb_data: u32::try_from(input.len()).map_err(|_| "payload too large".to_string())?,
            pb_data: if input.is_empty() {
                std::ptr::null_mut()
            } else {
                input.as_mut_ptr()
            },
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let result = unsafe {
            let vec = if out_blob.pb_data.is_null() || out_blob.cb_data == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize).to_vec()
            };
            if !out_blob.pb_data.is_null() {
                LocalFree(out_blob.pb_data.cast());
            }
            vec
        };
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mono-storage-test-{tag}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn secret_round_trip_and_legacy_plaintext_fallback() {
        let dir = temp_test_dir("secret");
        let path = dir.join("test-session.json");

        // Legacy plaintext JSON string loads cleanly and reports legacy flag.
        std::fs::write(&path, serde_json::to_vec_pretty(&"MUSIC_U=legacy").unwrap()).unwrap();
        assert_eq!(
            load_secret_at(&path),
            Some(("MUSIC_U=legacy".to_string(), true))
        );

        // Saving re-encodes with DPAPI on Windows (no plaintext leaked on disk).
        save_secret_at(&path, "MUSIC_U=secret_token_123").unwrap();
        let on_disk = std::fs::read_to_string(&path).unwrap();
        #[cfg(target_os = "windows")]
        {
            assert!(on_disk.contains("mono_dpapi_v1"));
            assert!(!on_disk.contains("secret_token_123"));
            assert_eq!(
                load_secret_at(&path),
                Some(("MUSIC_U=secret_token_123".to_string(), false))
            );
        }
        #[cfg(not(target_os = "windows"))]
        assert_eq!(
            load_secret_at(&path),
            Some(("MUSIC_U=secret_token_123".to_string(), true))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_overwrites_without_leaving_tmp_files() {
        let dir = temp_test_dir("atomic");
        let path = dir.join("config.json");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(entries.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
