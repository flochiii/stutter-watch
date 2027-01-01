//! Linux Secret Service (`org.freedesktop.secrets`) integration for storing the
//! per-directory 256-bit `.swlog` master key via the existing `zbus` dependency.
//!
//! When no Secret Service daemon is reachable (e.g. headless CI/SSH or locked
//! keyring requiring interactive prompt), startup cleanly falls back to the
//! mode-`0600` `.swlog.key` file handled by `core-storage`.

use anyhow::{Context, Result, bail};
use std::{collections::HashMap, fs::File, io::Read, path::Path, sync::OnceLock, time::Duration};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const SERVICE_BUS: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const DEFAULT_COLLECTION_PATH: &str = "/org/freedesktop/secrets/aliases/default";
const KEY_LEN: usize = 32;
const KEYRING_TIMEOUT: Duration = Duration::from_secs(2);

static WARNED: OnceLock<()> = OnceLock::new();

type SecretTuple = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// Load or create the `.swlog` master key for `logs_dir` from the user's
/// Secret Service keyring and register it as the `core-storage` override.
/// Falls back to the `0600` `.swlog.key` file if the keyring is unavailable.
pub fn ensure_log_key(logs_dir: &Path) {
    let canonical = std::fs::canonicalize(logs_dir).unwrap_or_else(|_| logs_dir.to_path_buf());
    // Skip D-Bus lookup quickly when no session bus exists (e.g., headless CI).
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return;
    }
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(anyhow::Error::from)
        .and_then(|rt| {
            rt.block_on(async {
                tokio::time::timeout(KEYRING_TIMEOUT, fetch_or_store_key(&canonical))
                    .await
                    .context("Secret Service timed out")?
            })
        });
    match result {
        Ok(mut key) => {
            stutter_watch::storage::set_master_key_override(&canonical, Some(key));
            for b in &mut key {
                unsafe {
                    std::ptr::write_volatile(b, 0);
                }
            }
            std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        }
        Err(err) => {
            if WARNED.set(()).is_ok() {
                eprintln!(
                    "stutter-watch: Secret Service unavailable ({err}); using 0600 .swlog.key fallback"
                );
            }
        }
    }
}

async fn fetch_or_store_key(logs_root: &Path) -> Result<[u8; KEY_LEN]> {
    let connection = zbus::Connection::session().await?;
    let service = zbus::Proxy::new(
        &connection,
        SERVICE_BUS,
        SERVICE_PATH,
        "org.freedesktop.Secret.Service",
    )
    .await?;

    let empty_input = Value::from("");
    let (_output, session_path): (OwnedValue, OwnedObjectPath) =
        service.call("OpenSession", &("plain", empty_input)).await?;

    let mut attrs = HashMap::new();
    attrs.insert("application".to_string(), "stutter-watch".to_string());
    attrs.insert(
        "logs_root".to_string(),
        logs_root.to_string_lossy().into_owned(),
    );

    let result = read_or_create_item(&connection, &service, &session_path, &attrs).await;

    if let Ok(session) = zbus::Proxy::new(
        &connection,
        SERVICE_BUS,
        session_path,
        "org.freedesktop.Secret.Session",
    )
    .await
    {
        let _: zbus::Result<()> = session.call("Close", &()).await;
    }

    result
}

async fn read_or_create_item(
    connection: &zbus::Connection,
    service: &zbus::Proxy<'_>,
    session_path: &OwnedObjectPath,
    attrs: &HashMap<String, String>,
) -> Result<[u8; KEY_LEN]> {
    let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
        service.call("SearchItems", &(attrs,)).await?;

    let existing = if let Some(first) = unlocked.into_iter().next() {
        Some(first)
    } else if let Some(first) = locked.into_iter().next() {
        let (now_unlocked, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
            service.call("Unlock", &(vec![first],)).await?;
        if prompt.as_str() != "/" {
            bail!("Keyring is locked and requires an interactive prompt");
        }
        now_unlocked.into_iter().next()
    } else {
        None
    };

    if let Some(item_path) = existing {
        let secrets: HashMap<OwnedObjectPath, SecretTuple> = service
            .call("GetSecrets", &(vec![item_path.clone()], session_path))
            .await?;
        if let Some((_, _, mut value, _)) = secrets.into_values().next() {
            let parsed = decode_key_bytes(&value);
            value.fill(0);
            return parsed;
        }
    }

    let mut fresh = [0u8; KEY_LEN];
    File::open("/dev/urandom")
        .context("Cannot open /dev/urandom")?
        .read_exact(&mut fresh)?;
    let hex = hex_encode(&fresh);

    let collection = zbus::Proxy::new(
        connection,
        SERVICE_BUS,
        DEFAULT_COLLECTION_PATH,
        "org.freedesktop.Secret.Collection",
    )
    .await?;

    let mut props: HashMap<String, Value<'_>> = HashMap::new();
    props.insert(
        "org.freedesktop.Secret.Item.Label".to_string(),
        Value::from("stutter-watch log key"),
    );
    props.insert(
        "org.freedesktop.Secret.Item.Attributes".to_string(),
        Value::from(attrs.clone()),
    );

    let secret: SecretTuple = (
        session_path.clone(),
        Vec::new(),
        hex.into_bytes(),
        "text/plain".to_string(),
    );

    let (item_path, prompt): (OwnedObjectPath, OwnedObjectPath) = collection
        .call("CreateItem", &(props, secret, true))
        .await?;
    if item_path.as_str() == "/" && prompt.as_str() != "/" {
        fresh.fill(0);
        bail!("Keyring collection requires an interactive prompt to create key");
    }

    Ok(fresh)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn decode_key_bytes(raw: &[u8]) -> Result<[u8; KEY_LEN]> {
    if raw.len() == KEY_LEN {
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(raw);
        return Ok(key);
    }
    let text = std::str::from_utf8(raw).context("Stored keyring secret is invalid UTF-8")?;
    let trimmed = text.trim();
    if trimmed.len() != KEY_LEN * 2 || !trimmed.is_ascii() {
        bail!("Stored keyring secret has unexpected length");
    }
    let mut key = [0u8; KEY_LEN];
    for (dst, pair) in key.iter_mut().zip(trimmed.as_bytes().chunks_exact(2)) {
        let s = std::str::from_utf8(pair)?;
        *dst = u8::from_str_radix(s, 16)?;
    }
    Ok(key)
}
