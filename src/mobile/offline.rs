use crate::model::{Foreground, FrameObservation, Frames, Record, Sample, now_ms};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

static IMPORT_SERIAL: AtomicU64 = AtomicU64::new(0);
static EXPORT_LEASE_SERIAL: AtomicU64 = AtomicU64::new(0);
static EXPORT_LEASES: OnceLock<Mutex<BTreeMap<String, crate::workflow::ExportLease>>> =
    OnceLock::new();
const STAGING_OWNER: &[u8] = b"stutter-watch.android-derived-imports.v1\n";

struct OwnedImport(PathBuf);
impl Drop for OwnedImport {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Publish a completed derived capture without replacing an existing file.
/// Android's app-private FUSE layer may reject hard links. The staging file is
/// on the same private filesystem, so atomically move it into place instead.
fn publish_derived_capture(source: &Path, destination: &Path) -> Result<()> {
    publish_derived_capture_with(source, destination, |source, destination| {
        std::fs::hard_link(source, destination)
    })
}

fn publish_derived_capture_with(
    source: &Path,
    destination: &Path,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    match link(source, destination) {
        Ok(()) => Ok(()),
        Err(link_error) if link_error.kind() != std::io::ErrorKind::AlreadyExists => {
            crate::file_publish::rename_no_replace(source, destination).with_context(|| {
                format!("Hard-link publication failed ({link_error}); atomic move fallback failed")
            })
        }
        Err(error) => Err(error).context("Derived capture already exists; preserving the original"),
    }
}

fn import_staging(root: &Path) -> Result<PathBuf> {
    let directory = root.join(".android-derived-imports");
    match std::fs::create_dir(&directory) {
        Ok(()) => {
            let mut marker = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join("OWNER"))?;
            marker.write_all(STAGING_OWNER)?;
            marker.sync_all()?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = std::fs::symlink_metadata(&directory)?;
    let marker = directory.join("OWNER");
    let marker_meta = std::fs::symlink_metadata(&marker)?;
    ensure!(
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && marker_meta.is_file()
            && !marker_meta.file_type().is_symlink()
            && marker_meta.len() == STAGING_OWNER.len() as u64
            && std::fs::read(&marker)? == STAGING_OWNER,
        "Unrecognized derived import staging directory"
    );
    for entry in std::fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let owned_name = name
            .strip_prefix("import-")
            .and_then(|name| name.strip_suffix(".partial"))
            .is_some_and(|nonce| {
                !nonce.is_empty() && nonce.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
            });
        let metadata = std::fs::symlink_metadata(entry.path())?;
        if owned_name
            && metadata.is_file()
            && !metadata.file_type().is_symlink()
            && metadata
                .modified()?
                .elapsed()
                .is_ok_and(|age| age.as_secs() >= 86400)
        {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(directory)
}

fn create_owned_import(path: &Path) -> Result<(OwnedImport, File)> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    Ok((OwnedImport(path.to_path_buf()), file))
}

/// Offline work never opens a recorder or takes the service's recorder mutex.
pub fn offline_command(input: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Request {
        directory: PathBuf,
        command: String,
        #[serde(default)]
        payload: Value,
    }
    ensure!(input.len() <= 1024 * 1024, "Request exceeds limit");
    let request: Request = serde_json::from_str(input)?;
    ensure!(
        request.directory.is_absolute()
            && !request
                .directory
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
        "Invalid private recording root"
    );
    #[cfg(target_os = "android")]
    ensure!(
        is_private_android_root(&request.directory),
        "Recording root is not app-private"
    );
    std::fs::create_dir_all(&request.directory)?;
    let root = request.directory.canonicalize()?;
    #[cfg(target_os = "android")]
    {
        ensure!(
            is_private_android_root(&root),
            "Recording root is not app-private"
        );
    }
    if request.command == "lease_export" {
        let filename = request.payload["filename"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Export filename is required"))?;
        ensure!(filename.len() <= 160, "Invalid export filename");
        let lease = crate::workflow::lease_export(&root, filename)?;
        let leases = EXPORT_LEASES.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut leases = leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ensure!(leases.len() < 16, "Too many exports are being read");
        let lease_id = format!(
            "{}-{}",
            std::process::id(),
            EXPORT_LEASE_SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        leases.insert(lease_id.clone(), lease);
        return Ok(serde_json::to_string(&json!({"lease_id":lease_id}))?);
    }
    if request.command == "release_export_lease" {
        let lease_id = request.payload["lease_id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Export lease ID is required"))?;
        ensure!(lease_id.len() <= 64, "Invalid export lease ID");
        let leases = EXPORT_LEASES.get_or_init(|| Mutex::new(BTreeMap::new()));
        let released = leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(lease_id)
            .is_some();
        return Ok(serde_json::to_string(&json!({"released":released}))?);
    }
    let value = if request.command == "import_frames" {
        let name = request.payload["path"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Derived file is required"))?;
        ensure!(
            name.len() <= 240
                && name.ends_with(".frames.json")
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')),
            "Invalid derived capture ID"
        );
        let source = root.join(name).canonicalize()?;
        ensure!(
            source.starts_with(&root)
                && source.is_file()
                && std::fs::metadata(&source)?.len() <= 16 * 1024 * 1024,
            "Derived capture exceeds limit"
        );
        #[derive(Deserialize)]
        struct Derived {
            observations: Vec<FrameObservation>,
            source_file: String,
            complete: bool,
        }
        let derived: Derived = serde_json::from_reader(std::fs::File::open(source)?)?;
        ensure!(
            derived.source_file.len() <= 240 && !derived.source_file.contains(['/', '\\']),
            "Invalid source provenance"
        );
        ensure!(
            derived.observations.len() <= 20000,
            "Too many frame observations"
        );
        let derived_root = if request.payload["protected"].as_bool().unwrap_or(false) {
            root.join("protected")
        } else {
            root.clone()
        };
        ensure!(
            !std::fs::symlink_metadata(&derived_root)
                .is_ok_and(|meta| meta.file_type().is_symlink()),
            "Derived directory cannot be a link"
        );
        std::fs::create_dir_all(&derived_root)?;
        let destination = derived_root.join(format!(
            "stutter-{}.jsonl.lz4",
            name.trim_end_matches(".frames.json")
        ));
        ensure!(
            !std::fs::symlink_metadata(&destination)
                .is_ok_and(|meta| meta.file_type().is_symlink()),
            "Derived capture cannot be a link"
        );
        ensure!(
            crate::storage::free_bytes(&root)? > 64 * 1024 * 1024 + 32 * 1024 * 1024,
            "Derived import would consume the recording disk reserve"
        );
        let staging = import_staging(&root)?;
        let staging_file = staging.join(format!(
            "import-{:x}-{:x}.partial",
            now_ms(),
            IMPORT_SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let (temporary, file) = create_owned_import(&staging_file)?;
        let file = std::io::BufWriter::new(file);
        let mut writer = lz4_flex::frame::FrameEncoder::with_frame_info(
            lz4_flex::frame::FrameInfo::new()
                .block_size(lz4_flex::frame::BlockSize::Max64KB)
                .content_checksum(true),
            file,
        );
        let start = request.payload["start_ms"].as_u64().unwrap_or(0);
        let provenance = Record::Event {
            ts_ms: start,
            name: "android_trace_derivation".into(),
            detail: format!(
                "source={};complete={};kind=work_duration;timebase=boot_monotonic;loss=unknown",
                derived.source_file, derived.complete
            ),
        };
        serde_json::to_writer(&mut writer, &crate::model::format_marker())?;
        writer.write_all(b"\n")?;
        serde_json::to_writer(&mut writer, &provenance)?;
        writer.write_all(b"\n")?;
        for frames in derived.observations.chunks(1024) {
            let sample = Sample {
                ts_ms: start,
                frames: Frames {
                    observations: frames.to_vec(),
                    ..Default::default()
                },
                foreground: Foreground {
                    program: request.payload["target"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            serde_json::to_writer(&mut writer, &Record::Sample(Box::new(sample)))?;
            writer.write_all(b"\n")?;
        }
        let mut writer = writer.finish()?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        // A concurrently created or previously imported capture is never replaced.
        // Staging lives on the same app-private filesystem as the destination.
        publish_derived_capture(&temporary.0, &destination)?;
        let library = crate::session_library::SessionLibrary::new(&root)?;
        let id = crate::session_library::capture_id(&destination)?;
        let mut metadata = library.load_metadata(&id)?;
        if metadata.name.is_empty() && metadata.target.is_empty() {
            metadata.name = request.payload["name"]
                .as_str()
                .filter(|name| name.len() <= 240)
                .unwrap_or_else(|| name.trim_end_matches(".frames.json"))
                .into();
            metadata.target = request.payload["target"]
                .as_str()
                .unwrap_or_default()
                .into();
            metadata.hardware = request.payload["hardware"]
                .as_str()
                .unwrap_or_default()
                .into();
            metadata.os = request.payload["os"].as_str().unwrap_or_default().into();
            metadata.power_mode = request.payload["power_mode"]
                .as_str()
                .unwrap_or_default()
                .into();
            library.save_metadata(&id, &metadata)?;
        }
        json!({"saved":true,"file":destination.file_name().unwrap_or_default().to_string_lossy()})
    } else {
        // Import accepts only the picker-created file below this app's recording root.
        let mut payload = request.payload;
        if request.command == "import" {
            let name = payload["path"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Import file is required"))?;
            ensure!(
                name.len() <= 240
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')),
                "Invalid import filename"
            );
            let source = root.join(name).canonicalize()?;
            ensure!(source.starts_with(&root), "Import escaped private root");
            payload["path"] = json!(source);
        }
        crate::workflow::command(&root, &request.command, &payload.to_string())?
    };
    Ok(serde_json::to_string(&value)?)
}

#[cfg(test)]
mod import_tests {
    use super::*;

    #[test]
    fn export_cleanup_does_not_build_the_capture_library_or_create_exports() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("recordings");
        let request = json!({"directory":root,"command":"cleanup_exports"}).to_string();
        let report: Value = serde_json::from_str(&offline_command(&request).unwrap()).unwrap();
        assert_eq!(report["removed_copies"], 0);
        assert!(root.is_dir());
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
    }

    #[test]
    fn derived_publication_falls_back_from_denied_hardlinks_without_overwriting() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("staged.partial");
        let destination = directory.path().join("stutter-trace.jsonl.lz4");
        std::fs::write(&source, b"complete derived capture").unwrap();
        publish_derived_capture_with(&source, &destination, |_, _| {
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        })
        .unwrap();
        assert_eq!(
            std::fs::read(&destination).unwrap(),
            b"complete derived capture"
        );
        assert!(!source.exists());
        std::fs::write(&source, b"replacement capture").unwrap();
        assert!(
            publish_derived_capture_with(&source, &destination, |_, _| {
                Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            })
            .is_err()
        );
        assert_eq!(
            std::fs::read(&destination).unwrap(),
            b"complete derived capture"
        );
        assert_eq!(std::fs::read(&source).unwrap(), b"replacement capture");
    }

    #[test]
    fn failed_import_staging_creation_does_not_delete_the_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("import-existing.partial");
        std::fs::write(&path, b"another import owns this file").unwrap();
        assert!(create_owned_import(&path).is_err());
        assert_eq!(
            std::fs::read(path).unwrap(),
            b"another import owns this file"
        );
    }

    #[test]
    fn derived_capture_has_a_format_marker_and_collisions_preserve_original() {
        let directory = tempfile::tempdir().unwrap();
        let name = "trace-synthetic.frames.json";
        std::fs::write(directory.path().join(name), json!({"observations":[],"source_file":"trace-synthetic.perfetto-trace","complete":false}).to_string()).unwrap();
        let request =
            json!({"directory":directory.path(),"command":"import_frames","payload":{"path":name}})
                .to_string();
        let output: Value = serde_json::from_str(&offline_command(&request).unwrap()).unwrap();
        let capture = directory.path().join(output["file"].as_str().unwrap());
        let original = std::fs::read(&capture).unwrap();
        let mut records = Vec::new();
        crate::report::read_records(&capture, |record| records.push(record)).unwrap();
        assert!(matches!(records.first(), Some(Record::Format { .. })));
        assert!(
            matches!(&records[1], Record::Event { detail, .. } if detail.contains("loss=unknown"))
        );
        assert!(offline_command(&request).is_err());
        assert_eq!(original, std::fs::read(&capture).unwrap());
        assert_eq!(
            std::fs::read_dir(directory.path().join(".android-derived-imports"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn staging_refuses_unknown_directories_and_failed_import_drops_only_its_file() {
        let root = tempfile::tempdir().unwrap();
        let unknown = root.path().join(".android-derived-imports");
        std::fs::create_dir(&unknown).unwrap();
        std::fs::write(unknown.join("personal.partial"), "keep").unwrap();
        assert!(import_staging(root.path()).is_err());
        assert_eq!(
            std::fs::read(unknown.join("personal.partial")).unwrap(),
            b"keep"
        );
        let owned = root.path().join("exact-owned-file.partial");
        std::fs::write(&owned, "temporary").unwrap();
        drop(OwnedImport(owned.clone()));
        assert!(!owned.exists());
        assert!(unknown.join("personal.partial").exists());
    }
}

#[cfg(target_os = "android")]
fn is_private_android_root(root: &std::path::Path) -> bool {
    let path = root.to_string_lossy();
    (path.starts_with("/data/user/") || path.starts_with("/data/data/"))
        && (path.ends_with("/io.github.flochiii.stutterwatch/files/recordings")
            || path.ends_with("/io.github.flochiii.stutterwatch.debug/files/recordings"))
}
