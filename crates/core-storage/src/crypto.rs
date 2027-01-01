//! Encrypted, zstd-compressed `.swlog` container format shared across Windows, Linux, and Android.
//!
//! Layout:
//! - Magic:  `b"SWLOG1\0\0"` (8 bytes)
//! - Nonce:  random 96-bit ChaCha20-Poly1305 nonce (12 bytes)
//! - Cipher: ChaCha20-Poly1305(key, nonce, aad = Magic, plaintext = zstd_compress(bytes))
//!           with trailing 16-byte Poly1305 authentication tag.
//!
//! All recorded field names and values remain intact inside the encrypted container.

use anyhow::{Context, Result, bail, ensure};
use chacha20poly1305::{
    ChaCha20Poly1305, Key, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use rand_core::{OsRng, RngCore};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

pub const MAGIC: &[u8; 8] = b"SWLOG1\0\0";
pub const NONCE_LEN: usize = 12;
pub const KEY_LEN: usize = 32;
pub const KEY_FILE_NAME: &str = ".swlog.key";
pub const LOG_EXT: &str = "swlog";
pub const ZSTD_LEVEL: i32 = 3;
const MAX_ENCRYPTED_BYTES: usize = 64 * 1024 * 1024;
const MAX_DECOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;

static KEY_CACHE: OnceLock<Mutex<HashMap<PathBuf, [u8; KEY_LEN]>>> = OnceLock::new();
static KEY_OVERRIDE: OnceLock<Mutex<Option<[u8; KEY_LEN]>>> = OnceLock::new();

fn key_cache() -> &'static Mutex<HashMap<PathBuf, [u8; KEY_LEN]>> {
    KEY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Optional override hook for platform keystores (e.g., Android Keystore).
pub fn set_master_key_override(key: Option<[u8; KEY_LEN]>) {
    let slot = KEY_OVERRIDE.get_or_init(|| Mutex::new(None));
    *slot.lock().unwrap_or_else(|p| p.into_inner()) = key;
}

/// Derive the logs root directory that owns `.swlog.key` for a given segment path.
pub fn logs_root_for_path(path: &Path) -> PathBuf {
    let Some(parent) = path.parent() else {
        return PathBuf::from(".");
    };
    let name = parent.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if matches!(name, "incidents" | "protected" | "derived") {
        parent.parent().unwrap_or(parent).to_path_buf()
    } else {
        parent.to_path_buf()
    }
}

/// Load or create the 256-bit key for `logs_root`.
/// - On Windows, the key blob is sealed with DPAPI (`CryptProtectData`).
/// - On Linux and Android, the key file is created with mode `0600`.
pub fn load_or_create_key(logs_root: &Path) -> Result<[u8; KEY_LEN]> {
    if let Some(slot) = KEY_OVERRIDE.get()
        && let Some(key) = *slot.lock().unwrap_or_else(|p| p.into_inner())
    {
        return Ok(key);
    }
    let normalized = fs::canonicalize(logs_root).unwrap_or_else(|_| logs_root.to_path_buf());
    if let Some(key) = key_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&normalized)
        .copied()
    {
        return Ok(key);
    }
    fs::create_dir_all(logs_root)?;
    let key_path = logs_root.join(KEY_FILE_NAME);
    let key = if key_path.exists() {
        ensure!(
            !fs::symlink_metadata(&key_path)?.file_type().is_symlink(),
            "Key file must not be a symbolic link: {}",
            key_path.display()
        );
        let raw = fs::read(&key_path)
            .with_context(|| format!("Cannot read log key {}", key_path.display()))?;
        unseal_key(&raw).context("Cannot unlock log encryption key")?
    } else {
        let mut fresh = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut fresh);
        let sealed = seal_key(&fresh).context("Cannot protect log encryption key")?;
        let tmp = key_path.with_extension(format!("key.{}.tmp", std::process::id()));
        write_restricted_file(&tmp, &sealed)?;
        match fs::rename(&tmp, &key_path) {
            Ok(()) => fresh,
            Err(_) if key_path.exists() => {
                let _ = fs::remove_file(&tmp);
                let raw = fs::read(&key_path)?;
                unseal_key(&raw)?
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e.into());
            }
        }
    };
    key_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(normalized, key);
    Ok(key)
}

fn load_existing_key(logs_root: &Path) -> Result<[u8; KEY_LEN]> {
    if let Some(slot) = KEY_OVERRIDE.get()
        && let Some(key) = *slot.lock().unwrap_or_else(|p| p.into_inner())
    {
        return Ok(key);
    }
    let normalized = fs::canonicalize(logs_root).unwrap_or_else(|_| logs_root.to_path_buf());
    if let Some(key) = key_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&normalized)
        .copied()
    {
        return Ok(key);
    }
    let key_path = logs_root.join(KEY_FILE_NAME);
    ensure!(
        key_path.exists(),
        "Missing log encryption key: {}",
        key_path.display()
    );
    ensure!(
        !fs::symlink_metadata(&key_path)?.file_type().is_symlink(),
        "Key file must not be a symbolic link: {}",
        key_path.display()
    );
    let raw = fs::read(&key_path)
        .with_context(|| format!("Cannot read log key {}", key_path.display()))?;
    let key = unseal_key(&raw).context("Cannot unlock log encryption key")?;
    key_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(normalized, key);
    Ok(key)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn write_restricted_file(path: &Path, data: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn write_restricted_file(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn seal_key(plain: &[u8; KEY_LEN]) -> Result<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            windows::core::w!("stutter-watch log key"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .context("CryptProtectData failed")?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let vec = slice.to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            output.pbData as *mut _,
        )));
        Ok(vec)
    }
}

#[cfg(windows)]
fn unseal_key(blob: &[u8]) -> Result<[u8; KEY_LEN]> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: blob.len() as u32,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .context("CryptUnprotectData failed")?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let res = if slice.len() == KEY_LEN {
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(slice);
            Ok(key)
        } else {
            Err(anyhow::anyhow!("Unexpected unsealed key length"))
        };
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            output.pbData as *mut _,
        )));
        res
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn seal_key(plain: &[u8; KEY_LEN]) -> Result<Vec<u8>> {
    Ok(plain.to_vec())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn unseal_key(blob: &[u8]) -> Result<[u8; KEY_LEN]> {
    ensure!(blob.len() == KEY_LEN, "Unexpected log key length");
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(blob);
    Ok(key)
}

/// Compress with zstd and encrypt with ChaCha20-Poly1305 into the `.swlog` envelope.
pub fn encode_bytes(key: &[u8; KEY_LEN], plaintext: &[u8]) -> Result<Vec<u8>> {
    let compressed = zstd::stream::encode_all(Cursor::new(plaintext), ZSTD_LEVEL)
        .context("zstd compression failed")?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: &compressed,
                aad: MAGIC,
            },
        )
        .map_err(|_| anyhow::anyhow!("AEAD encryption failed"))?;
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Verify magic + AEAD tag, decrypt with ChaCha20-Poly1305, and zstd-decompress.
pub fn decode_bytes(key: &[u8; KEY_LEN], encrypted: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        encrypted.len() >= MAGIC.len() + NONCE_LEN + 16,
        "Log file is too short or truncated"
    );
    ensure!(
        &encrypted[..MAGIC.len()] == MAGIC,
        "Unrecognized log file header"
    );
    let nonce_bytes = &encrypted[MAGIC.len()..MAGIC.len() + NONCE_LEN];
    let ciphertext = &encrypted[MAGIC.len() + NONCE_LEN..];
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let compressed = cipher
        .decrypt(
            Nonce::from_slice(nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: MAGIC,
            },
        )
        .map_err(|_| anyhow::anyhow!("Log authentication failed (wrong key or tampered file)"))?;
    let decoder = zstd::stream::Decoder::new(Cursor::new(compressed))
        .context("Invalid zstd stream inside log")?;
    let mut plain = Vec::new();
    decoder
        .take(MAX_DECOMPRESSED_BYTES + 1)
        .read_to_end(&mut plain)
        .context("zstd decompression failed")?;
    ensure!(
        (plain.len() as u64) <= MAX_DECOMPRESSED_BYTES,
        "Decompressed log exceeds bounded limit"
    );
    Ok(plain)
}

/// Streaming-friendly writer that buffers plaintext records and writes one
/// authenticated zstd+ChaCha20-Poly1305 `.swlog` frame on `finish()`.
pub struct SwlogWriter<W: Write> {
    inner: W,
    logs_root: PathBuf,
    buf: Vec<u8>,
}

impl<W: Write> SwlogWriter<W> {
    pub fn new(inner: W, logs_root: &Path) -> Self {
        Self {
            inner,
            logs_root: logs_root.to_path_buf(),
            buf: Vec::new(),
        }
    }

    pub fn finish(mut self) -> Result<W> {
        let key = load_or_create_key(&self.logs_root)?;
        let encoded = encode_bytes(&key, &self.buf)?;
        self.inner.write_all(&encoded)?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for SwlogWriter<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Decrypt and decompress a `.swlog` file into a readable byte stream.
/// Plain `.jsonl` files (for explicitly exported/unencrypted inputs) are passed through directly.
pub fn decoded_reader(path: &Path) -> Result<Box<dyn Read>> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    if ext == "jsonl" {
        return Ok(Box::new(file));
    }
    if ext != LOG_EXT {
        bail!("Unsupported log format: {}", path.display());
    }
    let mut encrypted = Vec::new();
    file.take((MAX_ENCRYPTED_BYTES + 1) as u64)
        .read_to_end(&mut encrypted)?;
    ensure!(
        encrypted.len() <= MAX_ENCRYPTED_BYTES,
        "Encrypted log exceeds bounded size limit"
    );
    let root = logs_root_for_path(path);
    let key = load_existing_key(&root)?;
    let plain = decode_bytes(&key, &encrypted)
        .with_context(|| format!("Cannot decrypt log {}", path.display()))?;
    Ok(Box::new(Cursor::new(plain)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swlog_roundtrip_preserves_original_fields_and_rejects_tamper_or_wrong_key() {
        let mut key = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut key);
        let json = br#"{"foreground":{"title":"Secret Tab - Browser","program":"chrome.exe"},"cpu":{"usage_pct":42.5}}"#;
        let encoded = encode_bytes(&key, json).unwrap();
        assert!(encoded.starts_with(MAGIC));
        assert!(!encoded.windows(10).any(|w| w == b"Secret Tab"));
        assert!(!encoded.windows(10).any(|w| w == b"chrome.exe"));

        let decoded = decode_bytes(&key, &encoded).unwrap();
        assert_eq!(decoded, json);

        let mut wrong_key = key;
        wrong_key[0] ^= 1;
        assert!(decode_bytes(&wrong_key, &encoded).is_err());

        let mut tampered = encoded.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x40;
        assert!(decode_bytes(&key, &tampered).is_err());
    }

    #[test]
    fn swlog_writer_and_decoded_reader_use_logs_root_key() {
        let tmp = tempfile::tempdir().unwrap();
        let incidents = tmp.path().join("incidents");
        fs::create_dir_all(&incidents).unwrap();
        let seg = incidents.join("incident-1.swlog");
        let payload = br#"{"foreground":{"title":"Game Window","program":"game.exe"}}"#;
        let mut w = SwlogWriter::new(File::create(&seg).unwrap(), tmp.path());
        w.write_all(payload).unwrap();
        w.finish().unwrap();

        let mut out = Vec::new();
        decoded_reader(&seg).unwrap().read_to_end(&mut out).unwrap();
        assert_eq!(out, payload);

        // Removing key makes the file unreadable.
        let _ = fs::remove_file(tmp.path().join(KEY_FILE_NAME));
        key_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        assert!(decoded_reader(&seg).is_err());
    }
}
