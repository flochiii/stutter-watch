//! One service-owned recorder; Java never passes native pointers.
use jni::{
    JNIEnv,
    objects::{JClass, JString},
    sys::jstring,
};
use std::sync::{Mutex, OnceLock};
use stutter_watch::mobile::Session;

static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
static WORKBENCH: OnceLock<Mutex<()>> = OnceLock::new();

fn dispatch(command: &str, input: &str) -> Result<String, String> {
    if command == "set_log_key" {
        #[derive(serde::Deserialize)]
        struct Request {
            directory: String,
            key_hex: String,
        }
        let request: Request = serde_json::from_str(input).map_err(|error| error.to_string())?;
        let mut bytes = decode_hex(&request.key_hex)?;
        if bytes.len() != 32 {
            bytes.fill(0);
            return Err("Log key must be 32 bytes".into());
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes);
        bytes.fill(0);
        stutter_watch::storage::set_master_key_override(
            std::path::Path::new(&request.directory),
            Some(key),
        );
        key.fill(0);
        return Ok(r#"{"configured":true}"#.into());
    }
    if command == "verify_release_manifest" {
        #[derive(serde::Deserialize)]
        struct Request {
            manifest_hex: String,
            signature_hex: String,
        }
        let request: Request = serde_json::from_str(input).map_err(|error| error.to_string())?;
        let manifest = decode_hex(&request.manifest_hex)?;
        let signature = decode_hex(&request.signature_hex)?;
        if manifest.len() > 64 * 1024 || signature.len() > 16 * 1024 {
            return Err("Release manifest exceeds its size limit".into());
        }
        stutter_watch::update_manifest::verify(&manifest, &signature)
            .map_err(|error| error.to_string())?;
        return Ok(r#"{"verified":true}"#.into());
    }
    if command == "workbench" {
        let _guard = WORKBENCH
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        return stutter_watch::mobile::offline_command(input).map_err(|e| e.to_string());
    }
    let mut slot = SESSION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "Recorder lock poisoned".to_string())?;
    if command == "open" {
        if slot.is_none() {
            let session = Session::open(input).map_err(|e| e.to_string())?;
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(input)
                && let Some(dir) = val.get("directory").and_then(|d| d.as_str())
            {
                let base = std::path::Path::new(dir)
                    .parent()
                    .unwrap_or(std::path::Path::new(dir));
                stutter_watch::diag_log::init(base);
                stutter_watch::diag_log::install_panic_hook();
            }
            *slot = Some(session);
        }
        return Ok("{}".into());
    }
    if command == "close" {
        if let Some(mut session) = slot.take() {
            session.finish().map_err(|e| e.to_string())?;
        }
        return Ok("{}".into());
    }
    slot.as_mut()
        .ok_or_else(|| "Recorder is not open".to_string())?
        .command(command, input)
        .map_err(|e| e.to_string())
}

fn decode_hex(input: &str) -> Result<Vec<u8>, String> {
    if input.len() % 2 != 0 || input.len() > 160 * 1024 || !input.is_ascii() {
        return Err("Invalid hexadecimal update payload".into());
    }
    input
        .as_bytes()
        .chunks_exact(2)
        .map(|chunk| {
            let pair = std::str::from_utf8(chunk).map_err(|error| error.to_string())?;
            u8::from_str_radix(pair, 16).map_err(|error| error.to_string())
        })
        .collect()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_flochiii_stutterwatch_NativeCore_exchange(
    mut env: JNIEnv,
    _: JClass,
    command: JString,
    payload: JString,
) -> jstring {
    let result = (|| {
        let command: String = env.get_string(&command).map_err(|e| e.to_string())?.into();
        let payload: String = env.get_string(&payload).map_err(|e| e.to_string())?.into();
        if payload.len() > 1024 * 1024 {
            return Err("Native request exceeds limit".into());
        }
        dispatch(&command, &payload)
    })();
    let output = result.unwrap_or_else(|e| serde_json::json!({"error": e}).to_string());
    env.new_string(output)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_signature_bridge_is_bounded_and_rejects_nonproduction_signatures() {
        let manifest = b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  stutter-watch-0.7.0-windows-x64-setup.exe\n";
        let signature = b"untrusted comment: signature from rsign secret key\nRUQrIOEcucfGVyiPpG2IqxJ+qTxDzw2M7WDEwZGO/pSOAUm459OnPKw2PwDSh0K3B6+FkvrBFIQATvf93UXFipk+UaLePDWa9QA=\ntrusted comment: SHA256SUMS.txt\nUALK+Dnl/6y8jBH0VRxhtz9QsaUVKt19jOpxmGLAwsTZJK16doctmje7ZefQKfJFr7Ib9M+HLWCHn3jU+NihAQ==\n";
        let encoded = |bytes: &[u8]| {
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let request = serde_json::json!({"manifest_hex":encoded(manifest),"signature_hex":encoded(signature)});
        assert!(dispatch("verify_release_manifest", &request.to_string()).is_err());
        let tampered = serde_json::json!({"manifest_hex":encoded(b"tampered"),"signature_hex":encoded(signature)});
        assert!(dispatch("verify_release_manifest", &tampered.to_string()).is_err());
        assert!(decode_hex("0g").is_err());
        assert!(decode_hex("0").is_err());
    }
}
