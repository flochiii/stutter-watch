use crate::model::{Foreground, FrameObservation, Frames, Record, Sample, now_ms};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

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
        let temporary = destination.with_extension(format!("jsonl.{}.tmp", now_ms()));
        let file = std::io::BufWriter::new(
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?,
        );
        let mut writer = lz4_flex::frame::FrameEncoder::with_frame_info(
            lz4_flex::frame::FrameInfo::new()
                .block_size(lz4_flex::frame::BlockSize::Max64KB)
                .content_checksum(true),
            file,
        );
        use std::io::Write;
        let start = request.payload["start_ms"].as_u64().unwrap_or(0);
        let provenance = Record::Event {
            ts_ms: start,
            name: "android_trace_derivation".into(),
            detail: format!(
                "source={};complete={};kind=work_duration;timebase=boot_monotonic;loss=unknown",
                derived.source_file, derived.complete
            ),
        };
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
        std::fs::rename(&temporary, &destination)?;
        let library = crate::session_library::SessionLibrary::new(&root)?;
        let id = crate::session_library::capture_id(&destination)?;
        let mut metadata = library.load_metadata(&id)?;
        if metadata.name.is_empty() && metadata.target.is_empty() {
            metadata.name = name.trim_end_matches(".frames.json").into();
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

#[cfg(target_os = "android")]
fn is_private_android_root(root: &std::path::Path) -> bool {
    let path = root.to_string_lossy();
    (path.starts_with("/data/user/") || path.starts_with("/data/data/"))
        && (path.ends_with("/io.github.flochiii.stutterwatch/files/recordings")
            || path.ends_with("/io.github.flochiii.stutterwatch.debug/files/recordings"))
}
