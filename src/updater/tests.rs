use super::install::*;
use super::recovery::*;
use super::verify::*;
use super::*;
use crate::config::Updates;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn compares_semver_tags_and_ignores_prereleases() {
    assert_eq!(parse_version("v0.5.0"), Some((0, 5, 0)));
    assert_eq!(parse_version("0.10.2"), Some((0, 10, 2)));
    assert_eq!(parse_version("v0.5.1-rc.1"), None);
    assert!(is_newer("0.5.0", "v0.5.1"));
    assert!(is_newer("0.5.0", "v0.10.0"));
    assert!(!is_newer("0.5.0", "v0.5.0"));
    assert!(!is_newer("0.5.1", "v0.5.0"));
}

#[test]
fn enforces_cooldown_and_auto_check_flag() {
    let mut cfg = Updates::default();
    assert!(should_auto_check(&cfg, 100_000));
    cfg.last_checked_epoch_s = 100_000;
    assert!(!should_auto_check(&cfg, 100_000 + 3600));
    assert!(should_auto_check(&cfg, 100_000 + 12 * 3600));
    cfg.auto_check = false;
    assert!(!should_auto_check(&cfg, 100_000 + 24 * 3600));
}

#[test]
fn parses_release_json_and_verifies_sha256() {
    let kind = detect_install_kind();
    let asset_name = expected_asset_name("0.5.1", kind)
        .unwrap_or_else(|| "stutter-watch-0.5.1-windows-x64.zip".into());
    let body = serde_json::json!({
        "tag_name": "v0.5.1",
        "draft": false,
        "prerelease": false,
        "html_url": "https://github.com/flochiii/stutter-watch/releases/tag/v0.5.1",
        "assets": [
            {
                "name": asset_name,
                "browser_download_url": format!("https://github.com/flochiii/stutter-watch/releases/download/v0.5.1/{asset_name}")
            },
            {
                "name": "SHA256SUMS.txt",
                "browser_download_url": "https://github.com/flochiii/stutter-watch/releases/download/v0.5.1/SHA256SUMS.txt"
            }
        ]
    });
    let info = release_from_json("0.5.0", body.to_string().as_bytes())
        .unwrap()
        .expect("expected newer release");
    assert_eq!(info.version, "0.5.1");
    assert!(info.checksums_url.is_some());

    let payload = b"synthetic installer payload";
    let digest = format!("{:x}", Sha256::digest(payload));
    let sums = format!("{digest}  {asset_name}\n");
    let parsed = parse_sha256sums(&sums, &asset_name).unwrap();
    assert!(verify_sha256(payload, &parsed).is_ok());
    assert!(verify_sha256(b"tampered", &parsed).is_err());
}

#[test]
fn rejects_disallowed_update_hosts() {
    assert!(is_allowed_github_url(
        "https://api.github.com/repos/flochiii/stutter-watch/releases/latest"
    ));
    assert!(is_allowed_github_url(
        "https://objects.githubusercontent.com/abc"
    ));
    assert!(!is_allowed_github_url(
        "http://github.com/flochiii/stutter-watch"
    ));
    assert!(!is_allowed_github_url("https://evil.example.com/setup.exe"));
}

const FIXTURE_PUBLIC_KEY: &str = "RWQrIOEcucfGV7Ho9BpFFuY1bt0DvTo438nUM93u92YQUT+IMprRfiyo";
const FIXTURE_MANIFEST: &[u8] = b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  stutter-watch-0.7.0-windows-x64-setup.exe\n";
const FIXTURE_SIGNATURE: &[u8] = b"\
untrusted comment: signature from rsign secret key\n\
RUQrIOEcucfGVyiPpG2IqxJ+qTxDzw2M7WDEwZGO/pSOAUm459OnPKw2PwDSh0K3B6+FkvrBFIQATvf93UXFipk+UaLePDWa9QA=\n\
trusted comment: SHA256SUMS.txt\n\
UALK+Dnl/6y8jBH0VRxhtz9QsaUVKt19jOpxmGLAwsTZJK16doctmje7ZefQKfJFr7Ib9M+HLWCHn3jU+NihAQ==\n";
const FIXTURE_OTHER_KEY_SIGNATURE: &[u8] = b"\
untrusted comment: signature from rsign secret key\n\
RUS9xRcrw35PfbuT37RifWJ/6pOymPyN0uQmxMs6knMTEv+ZwUKyE+aUj+TC4+z52SXN4IZWP8Z6mqaPHFoV0gZPURg1aLGTPAI=\n\
trusted comment: SHA256SUMS.txt\n\
fyU+kHh4e/o2SdXkk2GBkdPlNpl9X02+WF8Ut1/YNJHznvfaMcVR2YTgYB23D8T6mT/7bp7sPy0bj/l3FsJVAQ==\n";

#[test]
fn verifies_valid_manifest_signature() {
    assert!(
        verify_manifest_with_key(FIXTURE_MANIFEST, FIXTURE_SIGNATURE, FIXTURE_PUBLIC_KEY).is_ok()
    );
}

#[test]
fn rejects_modified_manifest_byte() {
    let mut tampered = FIXTURE_MANIFEST.to_vec();
    tampered[0] ^= 0x01;
    assert!(verify_manifest_with_key(&tampered, FIXTURE_SIGNATURE, FIXTURE_PUBLIC_KEY).is_err());
}

#[test]
fn rejects_signature_from_other_key() {
    assert!(
        verify_manifest_with_key(
            FIXTURE_MANIFEST,
            FIXTURE_OTHER_KEY_SIGNATURE,
            FIXTURE_PUBLIC_KEY,
        )
        .is_err()
    );
    assert!(verify_manifest(FIXTURE_MANIFEST, FIXTURE_OTHER_KEY_SIGNATURE).is_err());
}

#[test]
fn rejects_missing_or_truncated_signature() {
    assert!(verify_manifest_with_key(FIXTURE_MANIFEST, b"", FIXTURE_PUBLIC_KEY).is_err());
    assert!(verify_manifest(FIXTURE_MANIFEST, b"").is_err());

    let truncated = &FIXTURE_SIGNATURE[..FIXTURE_SIGNATURE.len() / 2];
    assert!(verify_manifest_with_key(FIXTURE_MANIFEST, truncated, FIXTURE_PUBLIC_KEY).is_err());
    assert!(verify_manifest(FIXTURE_MANIFEST, truncated).is_err());
}

#[test]
fn rejects_empty_manifest() {
    assert!(verify_manifest_with_key(b"", FIXTURE_SIGNATURE, FIXTURE_PUBLIC_KEY).is_err());
    assert!(verify_manifest(b"", FIXTURE_SIGNATURE).is_err());
}

#[test]
fn rejects_release_without_minisig_and_skips_asset_download() {
    let asset_name = "stutter-watch-0.7.0-windows-x64.zip";
    let asset_url =
        format!("https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/{asset_name}");
    let sums_url =
        "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt";
    let body = serde_json::json!({
        "tag_name": "v0.7.0",
        "draft": false,
        "prerelease": false,
        "html_url": "https://github.com/flochiii/stutter-watch/releases/tag/v0.7.0",
        "assets": [
            {
                "name": asset_name,
                "browser_download_url": asset_url
            },
            {
                "name": "SHA256SUMS.txt",
                "browser_download_url": sums_url
            }
        ]
    });
    let mut info = release_from_json("0.6.21", body.to_string().as_bytes())
        .unwrap()
        .expect("expected newer release");
    assert!(info.checksums_url.is_some());
    assert!(info.signature_url.is_none());

    info.install_kind = InstallKind::WindowsPortable;
    info.asset_name = Some(asset_name.to_owned());
    info.asset_url = Some(asset_url.clone());

    let mut requested_urls = Vec::new();
    let err = download_and_install_with(
        &info,
        Path::new("config.toml"),
        |_| {},
        |url, _, _| {
            requested_urls.push(url.to_owned());
            Ok(FIXTURE_MANIFEST.to_vec())
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("SHA256SUMS.txt.minisig"),
        "unexpected error: {err:#}"
    );
    assert!(
        !requested_urls.contains(&asset_url),
        "asset must not be downloaded when signature is missing"
    );
    assert!(requested_urls.is_empty());
}

#[test]
fn rejects_release_with_invalid_minisig_and_skips_asset_download() {
    let asset_name = "stutter-watch-0.7.0-windows-x64.zip";
    let asset_url =
        format!("https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/{asset_name}");
    let sums_url =
        "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt";
    let sig_url =
        "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt.minisig";
    let body = serde_json::json!({
        "tag_name": "v0.7.0",
        "draft": false,
        "prerelease": false,
        "html_url": "https://github.com/flochiii/stutter-watch/releases/tag/v0.7.0",
        "assets": [
            {
                "name": asset_name,
                "browser_download_url": asset_url
            },
            {
                "name": "SHA256SUMS.txt",
                "browser_download_url": sums_url
            },
            {
                "name": "SHA256SUMS.txt.minisig",
                "browser_download_url": sig_url
            }
        ]
    });
    let mut info = release_from_json("0.6.21", body.to_string().as_bytes())
        .unwrap()
        .expect("expected newer release");
    assert_eq!(info.signature_url.as_deref(), Some(sig_url));

    info.install_kind = InstallKind::WindowsPortable;
    info.asset_name = Some(asset_name.to_owned());
    info.asset_url = Some(asset_url.clone());

    let mut requested_urls = Vec::new();
    let err = download_and_install_with(
        &info,
        Path::new("config.toml"),
        |_| {},
        |url, _, _| {
            requested_urls.push(url.to_owned());
            if url == sums_url {
                Ok(FIXTURE_MANIFEST.to_vec())
            } else if url == sig_url {
                Ok(FIXTURE_OTHER_KEY_SIGNATURE.to_vec())
            } else {
                panic!("unexpected download of {url}");
            }
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("signature verification failed"),
        "unexpected error: {err:#}"
    );
    assert_eq!(
        requested_urls,
        vec![sums_url.to_owned(), sig_url.to_owned()]
    );
}

#[test]
fn stage_dir_name_uses_16_random_bytes_and_is_unique() {
    let first = generate_stage_dir_name().expect("first random stage dir name");
    let second = generate_stage_dir_name().expect("second random stage dir name");
    let expected_len = UPDATE_STAGE_DIR_PREFIX.len() + UPDATE_STAGE_DIR_RANDOM_BYTES * 2;
    assert_eq!(first.len(), expected_len);
    assert_eq!(second.len(), expected_len);
    assert!(first.starts_with(UPDATE_STAGE_DIR_PREFIX));
    assert!(second.starts_with(UPDATE_STAGE_DIR_PREFIX));
    assert!(
        first[UPDATE_STAGE_DIR_PREFIX.len()..]
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    );
    assert!(
        second[UPDATE_STAGE_DIR_PREFIX.len()..]
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    );
    assert_ne!(first, second);
}

#[test]
fn exclusive_stage_dir_creation_rejects_existing_directory() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let existing = temp.path().join("stutter-watch-update-existing");
    create_stage_dir_at(&existing).expect("initial create_dir succeeds");
    let err = create_stage_dir_at(&existing).expect_err("duplicate create_dir must fail");
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);

    let unique = create_exclusive_stage_dir_in(temp.path()).expect("exclusive dir succeeds");
    assert!(unique.is_dir());
    assert_ne!(unique, existing);
}

#[test]
fn write_new_file_rejects_existing_file_without_overwriting() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let file_path = temp.path().join("payload.bin");
    write_new_file(&file_path, b"original").expect("initial write_new_file succeeds");

    let err = write_new_file(&file_path, b"tampered").expect_err("overwrite must fail");
    assert!(
        err.chain().any(|cause| cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)),
        "expected AlreadyExists error, got: {err:#}"
    );
    assert_eq!(fs::read(&file_path).unwrap(), b"original");
}

#[test]
fn open_read_locked_and_verify_sha256_detects_mismatch_and_accepts_valid() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let file_path = temp.path().join("staged.bin");
    let payload = b"verified-installer-bytes";
    write_new_file(&file_path, payload).expect("write staged file");

    let valid_hash = sha256_hex(payload);
    let locked = open_read_locked_and_verify_sha256(&file_path, &valid_hash).expect("valid hash");
    drop(locked);

    let wrong_hash = sha256_hex(b"tampered-bytes");
    let err = open_read_locked_and_verify_sha256(&file_path, &wrong_hash).expect_err("wrong hash");
    assert!(
        err.to_string().contains("SHA-256 checksum mismatch"),
        "unexpected error: {err:#}"
    );
}

fn decode_base64_for_test(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    assert_eq!(bytes.len() % 4, 0, "base64 length must be multiple of 4");
    let val = |b: u8| -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("unexpected base64 char: {b:?}"),
        }
    };
    for chunk in bytes.chunks_exact(4) {
        let b0 = val(chunk[0]) as u32;
        let b1 = val(chunk[1]) as u32;
        let b2 = if chunk[2] == b'=' {
            0
        } else {
            val(chunk[2]) as u32
        };
        let b3 = if chunk[3] == b'=' {
            0
        } else {
            val(chunk[3]) as u32
        };
        let triple = (b0 << 18) | (b1 << 12) | (b2 << 6) | b3;
        out.push(((triple >> 16) & 0xff) as u8);
        if chunk[2] != b'=' {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if chunk[3] != b'=' {
            out.push((triple & 0xff) as u8);
        }
    }
    out
}

#[test]
fn powershell_relaunch_args_use_encoded_command_without_temp_script_and_roundtrip() {
    let exe = Path::new(r"C:\Program Files\O'Brien\stutter-watch.exe");
    let cfg = Path::new(r"C:\Users\test\AppData\Roaming\stutter-watch\config.toml");
    let stage = Path::new(r"C:\Users\test\AppData\Local\Temp\stutter-watch-update-0123");
    let old = Path::new(r"C:\Program Files\O'Brien\.stutter-watch-old-abcd.exe");

    let spec =
        build_windows_relaunch_spec(4242, exe, cfg, stage, Some(old)).expect("valid relaunch spec");

    assert!(!spec.args.iter().any(|a| a == "-File" || a.contains(".ps1")));
    assert_eq!(spec.args[4], "-EncodedCommand");
    assert!(
        windows_command_line_utf16_len("powershell.exe", &spec.args)
            <= MAX_WINDOWS_COMMAND_LINE_UTF16
    );

    let raw_utf16 = decode_base64_for_test(&spec.args[5]);
    assert_eq!(raw_utf16.len() % 2, 0);
    let units: Vec<u16> = raw_utf16
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let decoded = String::from_utf16(&units).expect("valid UTF-16LE");
    assert_eq!(decoded, spec.script);
    assert!(!decoded.contains("O'Brien"));
    assert!(!decoded.contains("config.toml"));
    assert!(decoded.contains("$env:STUTTER_WATCH_EXE"));
    assert!(decoded.contains("$env:STUTTER_WATCH_CONFIG"));
    assert!(decoded.contains("$env:STUTTER_WATCH_STAGE_DIR"));
    assert!(decoded.contains("$env:STUTTER_WATCH_OLD_EXE"));
    assert!(!decoded.contains("Copy-Item"));
    assert_eq!(
        spec.envs,
        vec![
            ("STUTTER_WATCH_EXE", exe.as_os_str().to_os_string()),
            ("STUTTER_WATCH_CONFIG", cfg.as_os_str().to_os_string()),
            ("STUTTER_WATCH_STAGE_DIR", stage.as_os_str().to_os_string()),
            ("STUTTER_WATCH_OLD_EXE", old.as_os_str().to_os_string()),
        ]
    );
}

#[test]
fn powershell_relaunch_spec_isolates_unicode_quotes_and_injection_payloads() {
    let malicious_exe = Path::new(
        "C:\\Users\\O\u{2019}Brien\\O\u{2018}Connor\u{2019}; Start-Process calc; #\\stutter-watch.exe",
    );
    let malicious_cfg =
        Path::new("C:\\Users\\test\u{201A}dir\u{201B}\\config\nStart-Process calc.toml");
    let stage = Path::new("C:\\Temp\\stutter\u{2019}stage");

    let spec = build_windows_relaunch_spec(1337, malicious_exe, malicious_cfg, stage, None)
        .expect("unicode quotes in paths must not fail");

    assert!(!spec.script.contains('\u{2019}'));
    assert!(!spec.script.contains('\u{2018}'));
    assert!(!spec.script.contains('\u{201A}'));
    assert!(!spec.script.contains('\u{201B}'));
    assert!(!spec.script.contains("Start-Process calc"));
    assert!(!spec.script.contains("STUTTER_WATCH_OLD_EXE"));

    let raw_utf16 = decode_base64_for_test(&spec.args[5]);
    let units: Vec<u16> = raw_utf16
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let decoded = String::from_utf16(&units).expect("valid UTF-16LE");
    assert_eq!(decoded, spec.script);
    assert_eq!(spec.envs[0].1, malicious_exe.as_os_str());
    assert_eq!(spec.envs[1].1, malicious_cfg.as_os_str());
    assert_eq!(spec.envs[2].1, stage.as_os_str());
}

#[test]
fn windows_command_line_length_rejects_oversized_command_and_long_paths() {
    let oversized_arg = "A".repeat(MAX_WINDOWS_COMMAND_LINE_UTF16);
    let args = [oversized_arg];
    let err = validate_windows_command_line_length("powershell.exe", &args)
        .expect_err("command line exceeding 32,000 UTF-16 units must fail");
    assert!(err.to_string().contains("exceeds safe length"));

    let huge_dir = "x".repeat(MAX_WINDOWS_COMMAND_LINE_UTF16 + 100);
    let huge_exe = PathBuf::from(format!(r"C:\{huge_dir}\stutter-watch.exe"));
    let cfg = Path::new(r"C:\cfg\config.toml");
    let stage = Path::new(r"C:\stage");
    let err = build_windows_relaunch_spec(99, &huge_exe, cfg, stage, None)
        .err()
        .expect("oversized path must fail before any disk changes");
    assert!(err.to_string().contains("exceeds maximum length"));
}

#[test]
fn stage_dir_guard_cleans_up_on_drop_unless_disarmed() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let leaked_dir = create_exclusive_stage_dir_in(temp.path()).expect("create stage dir");
    fs::write(leaked_dir.join("payload.bin"), b"bytes").expect("write staged file");
    {
        let _guard = StageDirGuard::new(leaked_dir.clone());
    }
    assert!(
        !leaked_dir.exists(),
        "StageDirGuard must remove stage_dir on error/drop"
    );

    let kept_dir = create_exclusive_stage_dir_in(temp.path()).expect("create kept dir");
    {
        let mut guard = StageDirGuard::new(kept_dir.clone());
        guard.disarm();
    }
    assert!(
        kept_dir.exists(),
        "disarmed StageDirGuard must preserve stage_dir"
    );
}

#[cfg(windows)]
#[test]
fn portable_payload_partial_phase2_failure_rolls_back_all_changes() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let src_dir = temp.path().join("src");
    let dest_dir = temp.path().join("dest");
    fs::create_dir_all(src_dir.join("sub")).expect("create src");
    fs::create_dir_all(&dest_dir).expect("create dest");

    let current_exe = dest_dir.join("stutter-watch.exe");
    let existing_dll = dest_dir.join("helper.dll");
    let untouched_cfg = dest_dir.join("config.toml");
    fs::write(&current_exe, b"old-exe").expect("write old exe");
    fs::write(&existing_dll, b"old-dll").expect("write old dll");
    fs::write(&untouched_cfg, b"user-config").expect("write config");

    fs::write(src_dir.join("stutter-watch.exe"), b"new-exe").expect("write new exe");
    fs::write(src_dir.join("helper.dll"), b"new-dll").expect("write new dll");
    fs::write(src_dir.join("sub").join("extra.dat"), b"new-extra").expect("write extra");
    fs::write(src_dir.join("config.toml"), b"default-config").expect("write src config");

    let err = copy_portable_payload_with(&src_dir, &dest_dir, &current_exe, |path, idx| {
        if idx >= 2 {
            anyhow::bail!("simulated sharing violation on {}", path.display());
        }
        Ok(())
    })
    .expect_err("simulated phase 2 failure must fail");
    assert!(err.to_string().contains("simulated sharing violation"));

    assert_eq!(fs::read(&current_exe).unwrap(), b"old-exe");
    assert_eq!(fs::read(&existing_dll).unwrap(), b"old-dll");
    assert_eq!(fs::read(&untouched_cfg).unwrap(), b"user-config");
    assert!(!dest_dir.join("sub").exists());

    let leftovers: Vec<_> = fs::read_dir(&dest_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !leftovers
            .iter()
            .any(|name| name.starts_with(".stutter-watch-")),
        "unexpected leftover temp/backup files: {leftovers:?}"
    );
}

fn parse_windows_command_line_args(cmd: &str) -> Vec<String> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut args = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let mut arg = String::new();
        let mut in_quotes = false;
        while i < chars.len() {
            if !in_quotes && (chars[i] == ' ' || chars[i] == '\t') {
                break;
            }
            if chars[i] == '\\' {
                let mut backslashes = 0;
                while i < chars.len() && chars[i] == '\\' {
                    backslashes += 1;
                    i += 1;
                }
                if i < chars.len() && chars[i] == '"' {
                    arg.extend(std::iter::repeat_n('\\', backslashes / 2));
                    if backslashes % 2 == 0 {
                        in_quotes = !in_quotes;
                    } else {
                        arg.push('"');
                    }
                    i += 1;
                } else {
                    arg.extend(std::iter::repeat_n('\\', backslashes));
                }
            } else if chars[i] == '"' {
                if in_quotes && i + 1 < chars.len() && chars[i + 1] == '"' {
                    arg.push('"');
                    i += 2;
                } else {
                    in_quotes = !in_quotes;
                    i += 1;
                }
            } else {
                arg.push(chars[i]);
                i += 1;
            }
        }
        args.push(arg);
    }
    args
}

#[test]
fn powershell_relaunch_args_quote_config_path_with_spaces_and_reject_double_quotes() {
    let exe = Path::new(r"C:\Program Files\Stutter Watch\stutter-watch.exe");
    let cfg_with_spaces =
        Path::new(r"C:\Users\Alice Smith\AppData\Roaming\stutter watch\config.toml");
    let stage = Path::new(r"C:\Users\Alice Smith\AppData\Local\Temp\stage");

    let spec = build_windows_relaunch_spec(4242, exe, cfg_with_spaces, stage, None)
        .expect("path with spaces must succeed");

    assert!(spec.script.contains("AddSeconds(90)"));
    assert!(spec.script.contains("Get-Process -Id $pidToWait"));
    assert!(!spec.script.contains("@("));
    assert!(!spec.script.contains("Alice Smith"));
    assert!(
        spec.script
            .contains("$relaunchArgs = '--config \"' + $env:STUTTER_WATCH_CONFIG + '\" --panel'")
    );
    assert!(
        spec.script
            .contains("Start-Process -FilePath $env:STUTTER_WATCH_EXE -ArgumentList $relaunchArgs")
    );

    let cfg_env = spec
        .envs
        .iter()
        .find(|(k, _)| *k == "STUTTER_WATCH_CONFIG")
        .map(|(_, v)| v.to_string_lossy().into_owned())
        .expect("STUTTER_WATCH_CONFIG env present");
    let evaluated_args = format!("--config \"{cfg_env}\" --panel");
    assert!(evaluated_args.contains(&format!("\"{}\"", cfg_with_spaces.display())));

    let parsed = parse_windows_command_line_args(&evaluated_args);
    assert_eq!(
        parsed,
        vec![
            "--config".to_owned(),
            cfg_with_spaces.to_string_lossy().into_owned(),
            "--panel".to_owned(),
        ]
    );

    let bad_cfg = Path::new(r#"C:\Users\bad"dir\config.toml"#);
    let err = build_windows_relaunch_spec(4242, exe, bad_cfg, stage, None)
        .err()
        .expect("path containing double quote must fail");
    assert!(err.to_string().contains('"'));

    let bad_exe = Path::new(r#"C:\Program Files\bad"exe\stutter-watch.exe"#);
    let err = build_windows_relaunch_spec(4242, bad_exe, cfg_with_spaces, stage, None)
        .err()
        .expect("exe path containing double quote must fail");
    assert!(err.to_string().contains('"'));
}

#[cfg(windows)]
#[test]
fn portable_payload_replaces_renamed_current_exe_in_place() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let src_dir = temp.path().join("src");
    let dest_dir = temp.path().join("dest");
    fs::create_dir_all(&src_dir).expect("create src");
    fs::create_dir_all(&dest_dir).expect("create dest");

    let current_exe = dest_dir.join("stutter-watch-custom.exe");
    let helper_dll = dest_dir.join("helper.dll");
    fs::write(&current_exe, b"old-custom-exe").expect("write old custom exe");
    fs::write(&helper_dll, b"old-dll").expect("write old dll");

    fs::write(src_dir.join("stutter-watch.exe"), b"new-exe").expect("write new exe");
    fs::write(src_dir.join("helper.dll"), b"new-dll").expect("write new dll");

    let mut staged = Vec::new();
    let mut created_dirs = Vec::new();
    collect_and_stage_portable_payload(
        &src_dir,
        &dest_dir,
        &current_exe,
        &mut staged,
        &mut created_dirs,
    )
    .expect("stage renamed exe plan");
    let exe_entry = staged
        .iter()
        .find(|item| item.is_current_exe)
        .expect("payload stutter-watch.exe must map to current_exe");
    assert_eq!(exe_entry.dest_path, current_exe);
    cleanup_staged_and_dirs(&staged, &created_dirs);

    let applied =
        copy_portable_payload(&src_dir, &dest_dir, &current_exe).expect("copy portable payload");
    let old_exe = applied
        .old_exe
        .clone()
        .expect("renamed current_exe must produce old_exe backup");
    assert!(old_exe.exists());
    applied.cleanup_non_exe_backups();
    assert_eq!(fs::read(&current_exe).unwrap(), b"new-exe");
    assert_eq!(fs::read(&helper_dll).unwrap(), b"new-dll");
    assert!(
        !dest_dir.join("stutter-watch.exe").exists(),
        "must not leave unrenamed stutter-watch.exe alongside renamed binary"
    );
}

#[cfg(windows)]
#[test]
fn portable_payload_phase1_staging_failure_cleans_up_temps_and_dirs() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let src_dir = temp.path().join("src");
    let dest_dir = temp.path().join("dest");
    fs::create_dir_all(src_dir.join("aaa_new_dir")).expect("create new_dir");
    fs::create_dir_all(src_dir.join("zzz_conflict")).expect("create conflict dir");
    fs::create_dir_all(&dest_dir).expect("create dest");

    let current_exe = dest_dir.join("stutter-watch.exe");
    let existing_file = dest_dir.join("existing.txt");
    let conflict_file = dest_dir.join("zzz_conflict");
    fs::write(&current_exe, b"old-exe").expect("write old exe");
    fs::write(&existing_file, b"keep-me").expect("write existing");
    fs::write(&conflict_file, b"not-a-dir").expect("write conflict file");

    fs::write(src_dir.join("aaa_new_dir").join("staged.dat"), b"new-data")
        .expect("write staged.dat");
    fs::write(src_dir.join("zzz_conflict").join("child.dat"), b"conflict")
        .expect("write child.dat");

    let err = copy_portable_payload(&src_dir, &dest_dir, &current_exe)
        .expect_err("directory-over-file conflict in phase 1 must fail");
    assert!(err.to_string().contains("not a regular directory"));

    assert!(
        !dest_dir.join("aaa_new_dir").exists(),
        "created directory must be removed on phase 1 failure"
    );
    assert_eq!(fs::read(&existing_file).unwrap(), b"keep-me");
    assert_eq!(fs::read(&conflict_file).unwrap(), b"not-a-dir");
    let leftovers: Vec<_> = fs::read_dir(&dest_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !leftovers
            .iter()
            .any(|name| name.starts_with(".stutter-watch-")),
        "unexpected leftover temp files after phase 1 failure: {leftovers:?}"
    );
}

#[cfg(windows)]
#[test]
fn portable_payload_rollback_failure_is_reported_in_error() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let src_dir = temp.path().join("src");
    let dest_dir = temp.path().join("dest");
    fs::create_dir_all(&src_dir).expect("create src");
    fs::create_dir_all(&dest_dir).expect("create dest");

    let current_exe = dest_dir.join("stutter-watch.exe");
    let first = dest_dir.join("a_first.dll");
    let second = dest_dir.join("b_second.dll");
    fs::write(&current_exe, b"old-exe").expect("write old exe");
    fs::write(&first, b"old-first").expect("write first");
    fs::write(&second, b"old-second").expect("write second");

    fs::write(src_dir.join("a_first.dll"), b"new-first").expect("write new first");
    fs::write(src_dir.join("b_second.dll"), b"new-second").expect("write new second");

    let err = copy_portable_payload_with(&src_dir, &dest_dir, &current_exe, |_, idx| {
        if idx == 1 {
            // Sabotage backup of the first file so rollback_applied_replacements fails.
            for entry in fs::read_dir(&dest_dir)? {
                let entry = entry?;
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".stutter-watch-bak-")
                {
                    fs::remove_file(entry.path())?;
                }
            }
            anyhow::bail!("simulated phase 2 failure");
        }
        Ok(())
    })
    .expect_err("phase 2 failure with broken rollback must fail");

    let full_err = format!("{err:#}");
    assert!(
        full_err.contains("Rollback encountered errors"),
        "missing rollback error summary in: {full_err}"
    );
    assert!(
        full_err.contains("failed to restore"),
        "missing restore failure detail in: {full_err}"
    );
    assert!(
        full_err.contains("simulated phase 2 failure"),
        "missing root cause in: {full_err}"
    );
}

#[cfg(unix)]
#[test]
fn linux_stage_verified_appimage_rejects_existing_file_and_verifies_sha256() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("create tempdir");
    let downloaded = temp.path().join("downloaded.AppImage");
    let payload = b"synthetic-appimage-bytes";
    fs::write(&downloaded, payload).expect("write downloaded appimage");
    let valid_hash = sha256_hex(payload);

    let existing = temp.path().join(".stutter-watch-update-existing.AppImage");
    fs::write(&existing, b"pre-existing").expect("create existing file");
    let err = stage_verified_appimage(&downloaded, &valid_hash, &existing)
        .expect_err("exclusive creation must reject existing file");
    assert!(
        err.chain().any(|cause| cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)),
        "expected AlreadyExists error, got: {err:#}"
    );
    assert_eq!(fs::read(&existing).unwrap(), b"pre-existing");

    let staged = temp.path().join(".stutter-watch-update-fresh.AppImage");
    stage_verified_appimage(&downloaded, &valid_hash, &staged).expect("valid staging");
    assert_eq!(fs::read(&staged).unwrap(), payload);
    let mode = fs::metadata(&staged).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755);

    let bad_staged = temp.path().join(".stutter-watch-update-bad.AppImage");
    let wrong_hash = sha256_hex(b"other-bytes");
    let err = stage_verified_appimage(&downloaded, &wrong_hash, &bad_staged)
        .expect_err("wrong hash must fail");
    assert!(err.to_string().contains("SHA-256 checksum mismatch"));
    assert!(!bad_staged.exists());
}

#[test]
fn receipt_paths_stay_inside_the_executable_directory() {
    let base = std::env::temp_dir().join("sw-receipt-base");
    let inside = base.join("sub").join("helper.dll");
    let stored = relative_receipt_path(&base, &inside).expect("nested path is accepted");
    assert!(
        stored.ends_with("helper.dll"),
        "unexpected stored path: {stored}"
    );
    assert!(!stored.contains(".."));
    let restored = resolve_receipt_relative_path(&base, &stored).expect("stored path resolves");
    assert_eq!(restored, inside);

    let separator = std::path::MAIN_SEPARATOR;
    let mut rejected = vec![
        "..".to_owned(),
        format!("..{separator}outside.dll"),
        format!("sub{separator}..{separator}..{separator}outside.dll"),
    ];
    if cfg!(windows) {
        rejected.push("C:\\Windows\\evil.dll".to_owned());
    } else {
        rejected.push("/etc/passwd".to_owned());
    }
    for stored in rejected {
        assert!(
            resolve_receipt_relative_path(&base, &stored).is_err(),
            "traversal or absolute path must be rejected: {stored}"
        );
    }

    let outside = base.join("..").join("outside.dll");
    assert!(relative_receipt_path(&base, &outside).is_err());
}

#[test]
fn update_receipt_roundtrip_and_ignores_unknown_fields() {
    let receipt = UpdateReceipt {
        schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
        from_version: "0.6.21".to_owned(),
        to_version: "0.7.0".to_owned(),
        started_ms: 1_733_000_000_000,
        phase: ReceiptPhase::Replacing,
        entries: vec![
            UpdateReceiptEntry {
                dest: "stutter-watch.exe".to_owned(),
                backup: Some(".stutter-watch-old-deadbeef.exe".to_owned()),
            },
            UpdateReceiptEntry {
                dest: "sub/new.dll".to_owned(),
                backup: None,
            },
        ],
    };
    let json = serde_json::to_string_pretty(&receipt).expect("serialize receipt");
    let parsed: UpdateReceipt = serde_json::from_str(&json).expect("deserialize receipt");
    assert_eq!(parsed, receipt);

    let with_extra = r#"{
        "schema_version": 1,
        "from_version": "0.6.21",
        "to_version": "0.7.0",
        "started_ms": 1733000000000,
        "phase": "done",
        "extra_future_field": { "nested": [1, 2, 3] },
        "entries": [
            {
                "dest": "stutter-watch.exe",
                "backup": null,
                "future_entry_flag": true
            }
        ]
    }"#;
    let parsed_extra: UpdateReceipt =
        serde_json::from_str(with_extra).expect("deserialize receipt with unknown fields");
    assert_eq!(parsed_extra.schema_version, 1);
    assert_eq!(parsed_extra.phase, ReceiptPhase::Done);
    assert_eq!(parsed_extra.entries.len(), 1);
    assert_eq!(parsed_extra.entries[0].dest, "stutter-watch.exe");
    assert_eq!(parsed_extra.entries[0].backup, None);
}

#[test]
fn write_update_receipt_is_atomic_and_removes_temp_on_error() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let dir = temp.path();
    let receipt_path = dir.join(UPDATE_RECEIPT_FILE);
    fs::write(&receipt_path, b"previous-receipt-content").expect("write initial receipt");

    let receipt = UpdateReceipt {
        schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
        from_version: "0.6.21".to_owned(),
        to_version: "0.7.0".to_owned(),
        started_ms: 42,
        phase: ReceiptPhase::Replacing,
        entries: vec![],
    };

    let err = write_update_receipt_with(dir, &receipt, |tmp_path| {
        assert!(
            tmp_path.exists(),
            "temp receipt must exist before rename hook"
        );
        anyhow::bail!("simulated failure before rename");
    })
    .expect_err("simulated failure must abort receipt write");
    assert!(err.to_string().contains("simulated failure before rename"));
    assert_eq!(
        fs::read(&receipt_path).unwrap(),
        b"previous-receipt-content",
        "existing receipt must remain untouched on failed atomic write"
    );

    let leftovers: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !leftovers
            .iter()
            .any(|name| name.starts_with(UPDATE_RECEIPT_TEMP_PREFIX)),
        "temporary receipt file must be removed on error: {leftovers:?}"
    );

    write_update_receipt(dir, &receipt).expect("valid receipt write must succeed");
    let persisted: UpdateReceipt =
        serde_json::from_slice(&fs::read(&receipt_path).unwrap()).expect("parse written receipt");
    assert_eq!(persisted, receipt);
}

#[test]
fn startup_recovery_replacing_restores_backups_in_reverse_and_removes_receipt() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let dir = temp.path();
    fs::create_dir_all(dir.join("sub")).expect("create subdir");

    fs::write(dir.join("stutter-watch.exe"), b"new-exe").expect("write new exe");
    fs::write(dir.join(".stutter-watch-old-1111.exe"), b"old-exe").expect("write old exe");
    fs::write(dir.join("sub/helper.dll"), b"new-dll").expect("write new dll");
    fs::write(dir.join("sub/.stutter-watch-bak-2222"), b"old-dll").expect("write old dll");
    fs::write(dir.join(".stutter-watch-tmp-3333"), b"leftover-tmp").expect("write leftover tmp");

    let receipt = UpdateReceipt {
        schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
        from_version: "0.6.21".to_owned(),
        to_version: "0.7.0".to_owned(),
        started_ms: 100,
        phase: ReceiptPhase::Replacing,
        entries: vec![
            UpdateReceiptEntry {
                dest: "stutter-watch.exe".to_owned(),
                backup: Some(".stutter-watch-old-1111.exe".to_owned()),
            },
            UpdateReceiptEntry {
                dest: "sub/helper.dll".to_owned(),
                backup: Some("sub/.stutter-watch-bak-2222".to_owned()),
            },
        ],
    };
    write_update_receipt(dir, &receipt).expect("write receipt");

    let report = recover_pending_update_in_dir(dir);
    assert_eq!(report.restored_count, 2);
    assert_eq!(report.error_count, 0);
    assert_eq!(fs::read(dir.join("stutter-watch.exe")).unwrap(), b"old-exe");
    assert_eq!(fs::read(dir.join("sub/helper.dll")).unwrap(), b"old-dll");
    assert!(!dir.join(UPDATE_RECEIPT_FILE).exists());
    assert!(!dir.join(".stutter-watch-old-1111.exe").exists());
    assert!(!dir.join("sub/.stutter-watch-bak-2222").exists());
    assert!(!dir.join(".stutter-watch-tmp-3333").exists());
}

#[test]
fn startup_recovery_replacing_partial_missing_backups_is_best_effort() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let dir = temp.path();

    fs::write(dir.join("first.dll"), b"new-first").expect("write first");
    fs::write(dir.join(".stutter-watch-bak-first"), b"old-first").expect("write first bak");
    fs::write(dir.join("second.dll"), b"existing-second").expect("write second");
    // third.dll has neither backup nor target on disk.

    let receipt = UpdateReceipt {
        schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
        from_version: "0.6.21".to_owned(),
        to_version: "0.7.0".to_owned(),
        started_ms: 100,
        phase: ReceiptPhase::Replacing,
        entries: vec![
            UpdateReceiptEntry {
                dest: "first.dll".to_owned(),
                backup: Some(".stutter-watch-bak-first".to_owned()),
            },
            UpdateReceiptEntry {
                dest: "second.dll".to_owned(),
                backup: Some(".stutter-watch-bak-missing".to_owned()),
            },
            UpdateReceiptEntry {
                dest: "third.dll".to_owned(),
                backup: Some(".stutter-watch-bak-third-missing".to_owned()),
            },
        ],
    };
    write_update_receipt(dir, &receipt).expect("write receipt");

    let report = recover_pending_update_in_dir(dir);
    assert_eq!(
        report.restored_count, 1,
        "available backup must still be restored"
    );
    assert_eq!(
        report.error_count, 1,
        "missing backup + missing target must record an error"
    );
    assert!(
        report
            .entries
            .iter()
            .any(|e| { e.level == RecoveryLogLevel::Warn && e.message.contains("second.dll") })
    );
    assert_eq!(fs::read(dir.join("first.dll")).unwrap(), b"old-first");
    assert_eq!(
        fs::read(dir.join("second.dll")).unwrap(),
        b"existing-second"
    );
    assert!(!dir.join(UPDATE_RECEIPT_FILE).exists());
}

#[test]
fn startup_recovery_staging_removes_temps_without_touching_targets() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let dir = temp.path();

    fs::write(dir.join("stutter-watch.exe"), b"original-exe").expect("write exe");
    fs::write(dir.join(".stutter-watch-tmp-aaaa"), b"staged-exe").expect("write tmp");
    fs::write(
        dir.join(format!("{UPDATE_RECEIPT_TEMP_PREFIX}bbbb")),
        b"partial-receipt",
    )
    .expect("write partial receipt");

    let receipt = UpdateReceipt {
        schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
        from_version: "0.6.21".to_owned(),
        to_version: "0.7.0".to_owned(),
        started_ms: 100,
        phase: ReceiptPhase::Staging,
        entries: vec![UpdateReceiptEntry {
            dest: "stutter-watch.exe".to_owned(),
            backup: None,
        }],
    };
    write_update_receipt(dir, &receipt).expect("write receipt");

    let report = recover_pending_update_in_dir(dir);
    assert_eq!(report.error_count, 0);
    assert_eq!(
        fs::read(dir.join("stutter-watch.exe")).unwrap(),
        b"original-exe"
    );
    assert!(!dir.join(".stutter-watch-tmp-aaaa").exists());
    assert!(
        !dir.join(format!("{UPDATE_RECEIPT_TEMP_PREFIX}bbbb"))
            .exists()
    );
    assert!(!dir.join(UPDATE_RECEIPT_FILE).exists());
}

#[test]
fn startup_recovery_done_removes_receipt_and_leftovers() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let dir = temp.path();

    fs::write(dir.join("stutter-watch.exe"), b"updated-exe").expect("write exe");
    fs::write(dir.join(".stutter-watch-old-9999.exe"), b"old-exe").expect("write old exe");
    fs::write(dir.join(".stutter-watch-bak-8888"), b"old-bak").expect("write old bak");
    fs::write(dir.join(".stutter-watch-tmp-7777"), b"old-tmp").expect("write old tmp");

    let receipt = UpdateReceipt {
        schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
        from_version: "0.6.21".to_owned(),
        to_version: "0.7.0".to_owned(),
        started_ms: 100,
        phase: ReceiptPhase::Done,
        entries: vec![],
    };
    write_update_receipt(dir, &receipt).expect("write receipt");

    let report = recover_pending_update_in_dir(dir);
    assert_eq!(report.error_count, 0);
    assert_eq!(report.cleaned_count, 3);
    assert_eq!(
        fs::read(dir.join("stutter-watch.exe")).unwrap(),
        b"updated-exe"
    );
    assert!(!dir.join(UPDATE_RECEIPT_FILE).exists());
    assert!(!dir.join(".stutter-watch-old-9999.exe").exists());
    assert!(!dir.join(".stutter-watch-bak-8888").exists());
    assert!(!dir.join(".stutter-watch-tmp-7777").exists());
}
