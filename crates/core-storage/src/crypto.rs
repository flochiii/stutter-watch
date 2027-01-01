//! Chunked, encrypted, zstd-compressed `.swlog` container format (`SWLOG2`)
//! shared across Windows, Linux, and Android.
//!
//! File layout:
//! - Header (24 bytes):
//!   - `magic`:     `b"SWLOG2\0\0"` (8 bytes)
//!   - `nonce_pfx`: random per-file prefix (8 bytes)
//!   - `chunk_sz`:  target uncompressed chunk size, little-endian `u32` (4 bytes)
//!   - `flags`:     reserved, little-endian `u32` = `0` (4 bytes)
//! - Sequence of independent authenticated chunks (`seq = 0, 1, 2, ...`):
//!   - `seq`:       chunk sequence number, little-endian `u64` (8 bytes)
//!   - `kind`:      `0` = data chunk, `1` = final chunk (1 byte)
//!   - `ct_len`:    ciphertext length including 16-byte tag, little-endian `u32` (4 bytes)
//!   - `ct`:        `ChaCha20-Poly1305(key, nonce, aad, zstd(chunk_plain))`
//!
//! Where:
//! - `nonce = nonce_pfx[8] || (seq as u32).to_le_bytes()` (unique 96-bit nonce per chunk)
//! - `aad   = magic[8] || nonce_pfx[8] || seq_le[8] || kind[1] || ct_len_le[4]`
//!
//! Because every chunk is independently authenticated and bound to `seq` and `kind`:
//! - Writers and readers hold only one chunk in memory at a time.
//! - `incident_header()` decodes only the first chunk instead of the whole file.
//! - Reordering, deletion, splicing, and silent truncation are all detected.
//! - Verified chunks preceding a truncated tail can still be read in tolerant mode.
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
    io::{Cursor, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{Ordering, compiler_fence},
    },
};

pub const MAGIC: &[u8; 8] = b"SWLOG2\0\0";
pub const NONCE_PREFIX_LEN: usize = 8;
pub const HEADER_LEN: usize = MAGIC.len() + NONCE_PREFIX_LEN + 4 + 4;
pub const CHUNK_HEADER_LEN: usize = 8 + 1 + 4;
pub const CHUNK_DATA: u8 = 0;
pub const CHUNK_FINAL: u8 = 1;
pub const CHUNK_TARGET_BYTES: usize = 64 * 1024;
pub const MAX_CHUNK_PLAIN_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CHUNK_CT_BYTES: usize = MAX_CHUNK_PLAIN_BYTES + 1024 * 1024;
pub const AEAD_TAG_LEN: usize = 16;
pub const KEY_LEN: usize = 32;
pub const KEY_FILE_NAME: &str = ".swlog.key";
pub const LOG_EXT: &str = "swlog";
pub const ZSTD_LEVEL: i32 = 3;

static KEY_CACHE: OnceLock<Mutex<HashMap<PathBuf, [u8; KEY_LEN]>>> = OnceLock::new();
static KEY_OVERRIDE: OnceLock<Mutex<HashMap<PathBuf, [u8; KEY_LEN]>>> = OnceLock::new();

fn key_cache() -> &'static Mutex<HashMap<PathBuf, [u8; KEY_LEN]>> {
    KEY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key_overrides() -> &'static Mutex<HashMap<PathBuf, [u8; KEY_LEN]>> {
    KEY_OVERRIDE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalize_root(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn zeroize(bytes: &mut [u8]) {
    for b in bytes {
        // SAFETY: `b` is a valid, uniquely borrowed byte.
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Register or clear a master key provided by an OS keystore (Android Keystore or Linux Secret Service)
/// for a specific `logs_root` directory.
pub fn set_master_key_override(logs_root: &Path, key: Option<[u8; KEY_LEN]>) {
    let normalized = normalize_root(logs_root);
    {
        let mut overrides = key_overrides().lock().unwrap_or_else(|p| p.into_inner());
        match key {
            Some(k) => {
                overrides.insert(normalized.clone(), k);
            }
            None => {
                if let Some(mut old) = overrides.remove(&normalized) {
                    zeroize(&mut old);
                }
            }
        }
    }
    // Keep the file key cache consistent with override changes.
    if let Some(mut old) = key_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&normalized)
    {
        zeroize(&mut old);
    }
}

#[cfg(test)]
pub(crate) fn clear_key_cache_for_test() {
    let mut cache = key_cache().lock().unwrap_or_else(|p| p.into_inner());
    for key in cache.values_mut() {
        zeroize(key);
    }
    cache.clear();
}

/// Derive the logs root directory that owns `.swlog.key` (or an OS keystore override)
/// for a given segment path.
pub fn logs_root_for_path(path: &Path) -> PathBuf {
    let Some(parent) = path.parent() else {
        return PathBuf::from(".");
    };
    let name = parent.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if matches!(name, "incidents" | "protected" | "derived")
        && let Some(grandparent) = parent.parent()
    {
        let norm_parent = normalize_root(parent);
        let norm_grand = normalize_root(grandparent);
        let has_override_grand = key_overrides()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&norm_grand);
        let has_override_parent = key_overrides()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&norm_parent);
        if has_override_grand
            || (!has_override_parent
                && (grandparent.join(KEY_FILE_NAME).exists()
                    || !parent.join(KEY_FILE_NAME).exists()))
        {
            return grandparent.to_path_buf();
        }
    }
    parent.to_path_buf()
}

fn ensure_not_symlink(path: &Path) -> Result<()> {
    ensure!(
        !fs::symlink_metadata(path)?.file_type().is_symlink(),
        "Key file must not be a symbolic link: {}",
        path.display()
    );
    Ok(())
}

fn read_unsealed_key_file(key_path: &Path) -> Result<[u8; KEY_LEN]> {
    ensure_not_symlink(key_path)?;
    let mut raw = fs::read(key_path)
        .with_context(|| format!("Cannot read log key {}", key_path.display()))?;
    let res = unseal_key(&raw).context("Cannot unlock log encryption key");
    zeroize(&mut raw);
    res
}

/// Load or create the 256-bit key for `logs_root`.
/// - If an OS keystore override is registered (Android Keystore / Linux Secret Service), it is used.
/// - On Windows, the key blob is sealed with DPAPI (`CryptProtectData`).
/// - On Linux and Android headless fallback, the key file is created with mode `0600`.
pub fn load_or_create_key(logs_root: &Path) -> Result<[u8; KEY_LEN]> {
    let normalized = normalize_root(logs_root);
    if let Some(key) = key_overrides()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&normalized)
        .copied()
    {
        return Ok(key);
    }
    if let Some(key) = key_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&normalized)
        .copied()
    {
        return Ok(key);
    }
    fs::create_dir_all(logs_root)?;
    let normalized = normalize_root(logs_root);
    let key_path = logs_root.join(KEY_FILE_NAME);
    let key = if key_path.exists() {
        read_unsealed_key_file(&key_path)?
    } else {
        let mut fresh = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut fresh);
        let sealed_res = seal_key(&fresh).context("Cannot protect log encryption key");
        let mut sealed = match sealed_res {
            Ok(s) => s,
            Err(e) => {
                zeroize(&mut fresh);
                return Err(e);
            }
        };
        let tmp = key_path.with_extension(format!("key.{}.tmp", std::process::id()));
        if let Err(e) = write_restricted_file(&tmp, &sealed) {
            zeroize(&mut sealed);
            zeroize(&mut fresh);
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        zeroize(&mut sealed);
        match fs::rename(&tmp, &key_path) {
            Ok(()) => fresh,
            Err(err) if err.kind() == ErrorKind::AlreadyExists || key_path.exists() => {
                let _ = fs::remove_file(&tmp);
                zeroize(&mut fresh);
                // Re-verify symlink safety before reading the racing winner's key file.
                read_unsealed_key_file(&key_path)?
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                zeroize(&mut fresh);
                return Err(err.into());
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
    let normalized = normalize_root(logs_root);
    if let Some(key) = key_overrides()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&normalized)
        .copied()
    {
        return Ok(key);
    }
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
    let key = read_unsealed_key_file(&key_path)?;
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
        let slice = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let res = if slice.len() == KEY_LEN {
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(slice);
            Ok(key)
        } else {
            Err(anyhow::anyhow!("Unexpected unsealed key length"))
        };
        zeroize(slice);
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

fn chunk_nonce(nonce_pfx: &[u8; NONCE_PREFIX_LEN], seq: u64) -> Result<[u8; 12]> {
    ensure!(seq < u32::MAX as u64, "Log chunk sequence exhausted");
    let mut nonce = [0u8; 12];
    nonce[..NONCE_PREFIX_LEN].copy_from_slice(nonce_pfx);
    nonce[NONCE_PREFIX_LEN..].copy_from_slice(&(seq as u32).to_le_bytes());
    Ok(nonce)
}

fn chunk_aad(nonce_pfx: &[u8; NONCE_PREFIX_LEN], seq: u64, kind: u8, ct_len: u32) -> [u8; 29] {
    let mut aad = [0u8; 29];
    aad[0..8].copy_from_slice(MAGIC);
    aad[8..16].copy_from_slice(nonce_pfx);
    aad[16..24].copy_from_slice(&seq.to_le_bytes());
    aad[24] = kind;
    aad[25..29].copy_from_slice(&ct_len.to_le_bytes());
    aad
}

fn encode_header(nonce_pfx: &[u8; NONCE_PREFIX_LEN], chunk_sz: u32) -> [u8; HEADER_LEN] {
    let mut header = [0u8; HEADER_LEN];
    header[0..8].copy_from_slice(MAGIC);
    header[8..16].copy_from_slice(nonce_pfx);
    header[16..20].copy_from_slice(&chunk_sz.to_le_bytes());
    header[20..24].copy_from_slice(&0u32.to_le_bytes());
    header
}

fn write_chunk(
    out: &mut impl Write,
    cipher: &ChaCha20Poly1305,
    nonce_pfx: &[u8; NONCE_PREFIX_LEN],
    seq: u64,
    kind: u8,
    plain: &[u8],
) -> Result<()> {
    ensure!(
        plain.len() <= MAX_CHUNK_PLAIN_BYTES,
        "Chunk plaintext exceeds bounded limit"
    );
    let compressed = zstd::stream::encode_all(Cursor::new(plain), ZSTD_LEVEL)
        .context("zstd compression failed")?;
    ensure!(
        compressed.len() + AEAD_TAG_LEN <= MAX_CHUNK_CT_BYTES,
        "Compressed chunk exceeds bounded limit"
    );
    let ct_len = (compressed.len() + AEAD_TAG_LEN) as u32;
    let nonce_bytes = chunk_nonce(nonce_pfx, seq)?;
    let aad = chunk_aad(nonce_pfx, seq, kind, ct_len);
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: &compressed,
                aad: &aad,
            },
        )
        .map_err(|_| anyhow::anyhow!("AEAD encryption failed"))?;
    debug_assert_eq!(ciphertext.len(), ct_len as usize);
    let mut hdr = [0u8; CHUNK_HEADER_LEN];
    hdr[0..8].copy_from_slice(&seq.to_le_bytes());
    hdr[8] = kind;
    hdr[9..13].copy_from_slice(&ct_len.to_le_bytes());
    out.write_all(&hdr)?;
    out.write_all(&ciphertext)?;
    Ok(())
}

/// Compress and encrypt bytes into a chunked `SWLOG2` container.
#[cfg(test)]
pub fn encode_bytes(key: &[u8; KEY_LEN], plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut nonce_pfx = [0u8; NONCE_PREFIX_LEN];
    OsRng.fill_bytes(&mut nonce_pfx);
    out.extend_from_slice(&encode_header(&nonce_pfx, CHUNK_TARGET_BYTES as u32));
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let mut seq = 0u64;
    if plaintext.is_empty() {
        write_chunk(&mut out, &cipher, &nonce_pfx, seq, CHUNK_FINAL, &[])?;
    } else {
        let mut chunks = plaintext.chunks(CHUNK_TARGET_BYTES).peekable();
        while let Some(chunk) = chunks.next() {
            let kind = if chunks.peek().is_none() {
                CHUNK_FINAL
            } else {
                CHUNK_DATA
            };
            write_chunk(&mut out, &cipher, &nonce_pfx, seq, kind, chunk)?;
            seq += 1;
        }
    }
    Ok(out)
}

/// Decrypt and decompress an entire `SWLOG2` buffer, verifying every chunk and the final flag.
#[cfg(test)]
pub fn decode_bytes(key: &[u8; KEY_LEN], encrypted: &[u8]) -> Result<Vec<u8>> {
    let mut reader = SwlogReader::new(Cursor::new(encrypted), *key)?;
    let mut out = Vec::new();
    reader.read_to_end(&mut out)?;
    Ok(out)
}

/// Streaming chunked writer that buffers at most one chunk (`CHUNK_TARGET_BYTES`)
/// and writes authenticated `zstd` + `ChaCha20-Poly1305` chunks as data arrives.
pub struct SwlogWriter<W: Write> {
    inner: W,
    logs_root: PathBuf,
    buf: Vec<u8>,
    cipher: Option<ChaCha20Poly1305>,
    nonce_pfx: [u8; NONCE_PREFIX_LEN],
    seq: u64,
    chunk_size: usize,
}

impl<W: Write> SwlogWriter<W> {
    pub fn new(inner: W, logs_root: &Path) -> Self {
        Self::with_chunk_size(inner, logs_root, CHUNK_TARGET_BYTES)
    }

    pub fn with_chunk_size(inner: W, logs_root: &Path, chunk_size: usize) -> Self {
        let chunk_size = chunk_size.clamp(1024, MAX_CHUNK_PLAIN_BYTES);
        Self {
            inner,
            logs_root: logs_root.to_path_buf(),
            buf: Vec::with_capacity(chunk_size.min(CHUNK_TARGET_BYTES)),
            cipher: None,
            nonce_pfx: [0u8; NONCE_PREFIX_LEN],
            seq: 0,
            chunk_size,
        }
    }

    fn ensure_started(&mut self) -> std::io::Result<()> {
        if self.cipher.is_some() {
            return Ok(());
        }
        let mut key = load_or_create_key(&self.logs_root).map_err(std::io::Error::other)?;
        let mut nonce_pfx = [0u8; NONCE_PREFIX_LEN];
        OsRng.fill_bytes(&mut nonce_pfx);
        self.inner
            .write_all(&encode_header(&nonce_pfx, self.chunk_size as u32))?;
        self.nonce_pfx = nonce_pfx;
        self.cipher = Some(ChaCha20Poly1305::new(Key::from_slice(&key)));
        zeroize(&mut key);
        Ok(())
    }

    fn flush_chunk(&mut self, kind: u8) -> std::io::Result<()> {
        self.ensure_started()?;
        let cipher = self
            .cipher
            .as_ref()
            .ok_or_else(|| std::io::Error::other("SwlogWriter cipher uninitialized"))?;
        write_chunk(
            &mut self.inner,
            cipher,
            &self.nonce_pfx,
            self.seq,
            kind,
            &self.buf,
        )
        .map_err(std::io::Error::other)?;
        self.buf.clear();
        self.seq += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        self.flush_chunk(CHUNK_FINAL)?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for SwlogWriter<W> {
    fn write(&mut self, mut data: &[u8]) -> std::io::Result<usize> {
        let total = data.len();
        while !data.is_empty() {
            let space = self.chunk_size.saturating_sub(self.buf.len());
            let take = data.len().min(space);
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() >= self.chunk_size {
                self.flush_chunk(CHUNK_DATA)?;
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Streaming chunked reader that authenticates and decompresses one `SWLOG2` chunk at a time.
pub struct SwlogReader<R: Read> {
    inner: R,
    cipher: ChaCha20Poly1305,
    nonce_pfx: [u8; NONCE_PREFIX_LEN],
    expected_seq: u64,
    seen_final: bool,
    plain: Vec<u8>,
    plain_pos: usize,
}

impl<R: Read> SwlogReader<R> {
    pub fn new(mut inner: R, mut key: [u8; KEY_LEN]) -> Result<Self> {
        let mut header = [0u8; HEADER_LEN];
        inner
            .read_exact(&mut header)
            .context("Log file is too short or truncated")?;
        if &header[0..8] != MAGIC {
            zeroize(&mut key);
            bail!("Unrecognized log file header");
        }
        let mut nonce_pfx = [0u8; NONCE_PREFIX_LEN];
        nonce_pfx.copy_from_slice(&header[8..16]);
        let chunk_sz = u32::from_le_bytes([header[16], header[17], header[18], header[19]]);
        let flags = u32::from_le_bytes([header[20], header[21], header[22], header[23]]);
        if flags != 0 || chunk_sz == 0 || chunk_sz as usize > MAX_CHUNK_PLAIN_BYTES {
            zeroize(&mut key);
            bail!("Unsupported log file header parameters");
        }
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
        zeroize(&mut key);
        let mut reader = Self {
            inner,
            cipher,
            nonce_pfx,
            expected_seq: 0,
            seen_final: false,
            plain: Vec::new(),
            plain_pos: 0,
        };
        // Eagerly authenticate the first chunk so wrong-key or tampered files
        // fail immediately at open time rather than lazily on the first read.
        reader.read_next_chunk()?;
        Ok(reader)
    }

    fn read_next_chunk(&mut self) -> std::io::Result<bool> {
        if self.seen_final {
            let mut extra = [0u8; 1];
            if self.inner.read(&mut extra)? > 0 {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidData,
                    "Trailing bytes after final log chunk",
                ));
            }
            return Ok(false);
        }
        let mut hdr = [0u8; CHUNK_HEADER_LEN];
        let mut filled = 0;
        while filled < CHUNK_HEADER_LEN {
            let n = self.inner.read(&mut hdr[filled..])?;
            if n == 0 {
                return Err(std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "Log file truncated before final chunk",
                ));
            }
            filled += n;
        }
        let seq = u64::from_le_bytes(hdr[0..8].try_into().unwrap_or([0; 8]));
        let kind = hdr[8];
        let ct_len = u32::from_le_bytes([hdr[9], hdr[10], hdr[11], hdr[12]]);
        if seq != self.expected_seq {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "Out-of-order or missing log chunk",
            ));
        }
        if kind != CHUNK_DATA && kind != CHUNK_FINAL {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "Unknown log chunk kind",
            ));
        }
        if (ct_len as usize) < AEAD_TAG_LEN || (ct_len as usize) > MAX_CHUNK_CT_BYTES {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "Invalid log chunk length",
            ));
        }
        let mut ct = vec![0u8; ct_len as usize];
        self.inner.read_exact(&mut ct).map_err(|_| {
            std::io::Error::new(ErrorKind::UnexpectedEof, "Truncated log chunk payload")
        })?;
        let nonce_bytes = chunk_nonce(&self.nonce_pfx, seq)
            .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e))?;
        let aad = chunk_aad(&self.nonce_pfx, seq, kind, ct_len);
        let compressed = self
            .cipher
            .decrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &ct,
                    aad: &aad,
                },
            )
            .map_err(|_| {
                std::io::Error::new(
                    ErrorKind::InvalidData,
                    "Log authentication failed (wrong key or tampered chunk)",
                )
            })?;
        let decoder = zstd::stream::Decoder::new(Cursor::new(compressed)).map_err(|e| {
            std::io::Error::new(ErrorKind::InvalidData, format!("Invalid zstd chunk: {e}"))
        })?;
        self.plain.clear();
        decoder
            .take(MAX_CHUNK_PLAIN_BYTES as u64 + 1)
            .read_to_end(&mut self.plain)
            .map_err(|e| {
                std::io::Error::new(
                    ErrorKind::InvalidData,
                    format!("zstd chunk decompression failed: {e}"),
                )
            })?;
        if self.plain.len() > MAX_CHUNK_PLAIN_BYTES {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "Decompressed log chunk exceeds bounded limit",
            ));
        }
        self.plain_pos = 0;
        self.expected_seq += 1;
        if kind == CHUNK_FINAL {
            self.seen_final = true;
        }
        Ok(true)
    }
}

impl<R: Read> Read for SwlogReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.plain_pos >= self.plain.len() {
            if !self.read_next_chunk()? {
                return Ok(0);
            }
        }
        let avail = &self.plain[self.plain_pos..];
        let n = avail.len().min(buf.len());
        buf[..n].copy_from_slice(&avail[..n]);
        self.plain_pos += n;
        Ok(n)
    }
}

/// Open a streaming authenticated `.swlog` reader.
/// Only `.swlog` (`SWLOG2`) capture files are supported; legacy `.jsonl` / `.jsonl.lz4` are rejected.
pub fn decoded_reader(path: &Path) -> Result<Box<dyn Read>> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if ext != LOG_EXT {
        bail!("Unsupported log format: {}", path.display());
    }
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let root = logs_root_for_path(path);
    let key = load_existing_key(&root)?;
    let reader = SwlogReader::new(file, key)
        .with_context(|| format!("Cannot decrypt log {}", path.display()))?;
    Ok(Box::new(reader))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swlog2_roundtrip_preserves_original_fields_and_rejects_tamper_or_wrong_key() {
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

        // Appending trailing bytes after the final chunk must fail authentication.
        let mut trailing = encoded.clone();
        trailing.push(0x00);
        assert!(decode_bytes(&key, &trailing).is_err());
    }

    #[test]
    fn swlog2_multi_chunk_preserves_leading_chunks_on_tail_truncation() {
        let tmp = tempfile::tempdir().unwrap();
        let seg = tmp.path().join("multi.swlog");
        let line = "a".repeat(2500) + "\n";
        let mut w = SwlogWriter::with_chunk_size(File::create(&seg).unwrap(), tmp.path(), 1024);
        for _ in 0..10 {
            w.write_all(line.as_bytes()).unwrap();
        }
        w.finish().unwrap();

        let mut full = String::new();
        decoded_reader(&seg)
            .unwrap()
            .read_to_string(&mut full)
            .unwrap();
        assert_eq!(full.len(), line.len() * 10);

        let mut bytes = fs::read(&seg).unwrap();
        bytes.truncate(bytes.len() - 16);
        fs::write(&seg, bytes).unwrap();

        let mut reader = decoded_reader(&seg).unwrap();
        let mut recovered = Vec::new();
        let err = reader.read_to_end(&mut recovered).unwrap_err();
        assert!(err.kind() == ErrorKind::UnexpectedEof || err.kind() == ErrorKind::InvalidData);
        assert!(!recovered.is_empty());
        assert!(recovered.len() < full.len());
    }

    #[test]
    fn swlog_writer_and_decoded_reader_use_logs_root_key_and_reject_jsonl() {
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

        let jsonl = tmp.path().join("legacy.jsonl");
        fs::write(&jsonl, b"{}\n").unwrap();
        assert!(decoded_reader(&jsonl).is_err());

        // Removing key makes the file unreadable.
        let _ = fs::remove_file(tmp.path().join(KEY_FILE_NAME));
        clear_key_cache_for_test();
        assert!(decoded_reader(&seg).is_err());
    }

    #[test]
    fn per_root_override_isolates_directories() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let key_a = [0x11u8; KEY_LEN];
        let key_b = [0x22u8; KEY_LEN];
        set_master_key_override(dir_a.path(), Some(key_a));
        set_master_key_override(dir_b.path(), Some(key_b));

        let file_a = dir_a.path().join("a.swlog");
        let mut w = SwlogWriter::new(File::create(&file_a).unwrap(), dir_a.path());
        w.write_all(b"alpha").unwrap();
        w.finish().unwrap();

        let mut buf = Vec::new();
        decoded_reader(&file_a)
            .unwrap()
            .read_to_end(&mut buf)
            .unwrap();
        assert_eq!(buf, b"alpha");

        // Switching dir_a override to key_b must fail decryption.
        set_master_key_override(dir_a.path(), Some(key_b));
        assert!(decoded_reader(&file_a).is_err());

        set_master_key_override(dir_a.path(), None);
        set_master_key_override(dir_b.path(), None);
    }

    #[test]
    fn empty_swlog_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let seg = tmp.path().join("empty-valid.swlog");
        let w = SwlogWriter::new(File::create(&seg).unwrap(), tmp.path());
        w.finish().unwrap();
        let mut out = Vec::new();
        decoded_reader(&seg).unwrap().read_to_end(&mut out).unwrap();
        assert!(out.is_empty());
    }
}
