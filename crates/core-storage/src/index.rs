use crate::rotation::{is_protected, managed_files};
use anyhow::{Result, ensure};
use core_model::{Incident, Record, now_ms};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SegmentIndexEntry {
    pub path: String,
    pub first_ts: Option<u64>,
    pub last_ts: Option<u64>,
    pub records: usize,
    pub compressed_bytes: u64,
    pub protected: bool,
    #[serde(default)]
    pub modified_ms: u64,
}

static INDEX_SERIAL: AtomicU64 = AtomicU64::new(0);

pub(crate) fn update_ts_bounds(ts: u64, first_ts: &mut Option<u64>, last_ts: &mut Option<u64>) {
    *first_ts = Some(first_ts.map_or(ts, |prev| prev.min(ts)));
    *last_ts = Some(last_ts.map_or(ts, |prev| prev.max(ts)));
}

pub(crate) fn update_incident_ts_bounds(
    incident: &Incident,
    first_ts: &mut Option<u64>,
    last_ts: &mut Option<u64>,
) {
    if incident.start_ms > 0 {
        update_ts_bounds(incident.start_ms, first_ts, last_ts);
    }
    if incident.end_ms > 0 {
        update_ts_bounds(incident.end_ms, first_ts, last_ts);
    }
    for trigger in &incident.triggers {
        if trigger.ts_ms > 0 {
            update_ts_bounds(trigger.ts_ms, first_ts, last_ts);
        }
    }
}

pub(crate) fn update_record_ts_bounds(
    record: &Record,
    first_ts: &mut Option<u64>,
    last_ts: &mut Option<u64>,
) {
    match record {
        Record::Sample(s) => update_ts_bounds(s.ts_ms, first_ts, last_ts),
        Record::Session { ts_ms, .. } | Record::Event { ts_ms, .. } => {
            update_ts_bounds(*ts_ms, first_ts, last_ts);
        }
        Record::Mark(t) => update_ts_bounds(t.ts_ms, first_ts, last_ts),
        Record::Incident(i) => update_incident_ts_bounds(i, first_ts, last_ts),
        Record::Summary(s) => {
            update_ts_bounds(s.start_ms.min(s.end_ms), first_ts, last_ts);
            update_ts_bounds(s.start_ms.max(s.end_ms), first_ts, last_ts);
        }
        Record::ExternalLog { imported_ms, .. } => {
            update_ts_bounds(*imported_ms, first_ts, last_ts);
        }
        Record::Format { .. } | Record::ExternalFrame { .. } => {}
    }
}

pub(crate) fn relative_index_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

pub(crate) fn system_time_ms(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn index_path(root: &Path) -> PathBuf {
    root.join("index.jsonl")
}

fn ensure_no_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure!(
            !metadata.file_type().is_symlink(),
            "Index path must not be a symbolic link: {}",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// Reads `index.jsonl` tolerantly, ignoring missing files, symlinks, and corrupt lines.
pub(crate) fn read_segment_index_map(root: &Path) -> BTreeMap<String, SegmentIndexEntry> {
    let path = index_path(root);
    if ensure_no_symlink(&path).is_err() {
        return BTreeMap::new();
    }
    let Ok(file) = File::open(&path) else {
        return BTreeMap::new();
    };
    let mut reader = BufReader::new(file);
    let mut entries = BTreeMap::new();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(entry) = serde_json::from_str::<SegmentIndexEntry>(trimmed)
                    && !entry.path.is_empty()
                {
                    entries.insert(entry.path.clone(), entry);
                }
            }
        }
    }
    entries
}

fn write_segment_index<'a>(
    root: &Path,
    entries: impl IntoIterator<Item = &'a SegmentIndexEntry>,
) -> Result<()> {
    let target = index_path(root);
    ensure_no_symlink(&target)?;
    let serial = INDEX_SERIAL.fetch_add(1, Ordering::Relaxed);
    let temp = root.join(format!(
        "index.jsonl.{}.{}.{}.tmp",
        std::process::id(),
        now_ms(),
        serial
    ));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        {
            let mut writer = BufWriter::new(&mut file);
            for entry in entries {
                serde_json::to_writer(&mut writer, entry)?;
                writer.write_all(b"\n")?;
            }
            writer.flush()?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(crate) fn upsert_index_entries(root: &Path, new_entries: &[SegmentIndexEntry]) -> Result<()> {
    let mut map = read_segment_index_map(root);
    for entry in new_entries {
        map.insert(entry.path.clone(), entry.clone());
    }
    write_segment_index(root, map.values())
}

pub(crate) fn remove_index_entries(root: &Path, removed_paths: &[String]) -> Result<()> {
    if !index_path(root).exists() {
        return Ok(());
    }
    let mut map = read_segment_index_map(root);
    let mut changed = false;
    for path in removed_paths {
        if map.remove(path).is_some() {
            changed = true;
        }
    }
    if changed {
        write_segment_index(root, map.values())?;
    }
    Ok(())
}

pub(crate) fn update_compressed_index_entry(
    root: &Path,
    old_rel: &str,
    new_rel: &str,
    compressed_bytes: u64,
    modified_ms: u64,
) -> Result<()> {
    if !index_path(root).exists() {
        return Ok(());
    }
    let mut map = read_segment_index_map(root);
    if let Some(mut entry) = map.remove(old_rel) {
        entry.path = new_rel.to_string();
        entry.compressed_bytes = compressed_bytes;
        entry.modified_ms = modified_ms;
        map.insert(entry.path.clone(), entry);
        write_segment_index(root, map.values())?;
    }
    Ok(())
}

/// Rebuilds `index.jsonl` from all managed capture files in `logs_dir`.
pub fn rebuild_segment_index_with(
    logs_dir: &Path,
    mut scan: impl FnMut(&Path, &mut dyn FnMut(Record)) -> Result<usize>,
) -> Result<usize> {
    if !logs_dir.exists() {
        return Ok(0);
    }
    ensure!(
        !fs::symlink_metadata(logs_dir)?.file_type().is_symlink(),
        "Log directory must not be a symlink: {}",
        logs_dir.display()
    );
    let mut entries = BTreeMap::new();
    for (path, modified, size) in managed_files(logs_dir)? {
        let Some(rel) = relative_index_path(logs_dir, &path) else {
            continue;
        };
        let mut first_ts = None;
        let mut last_ts = None;
        let Ok(records) = scan(&path, &mut |record| {
            update_record_ts_bounds(&record, &mut first_ts, &mut last_ts);
        }) else {
            continue;
        };
        let protected = is_protected(logs_dir, &path);
        entries.insert(
            rel.clone(),
            SegmentIndexEntry {
                path: rel,
                first_ts,
                last_ts,
                records,
                compressed_bytes: size,
                protected,
                modified_ms: system_time_ms(modified),
            },
        );
    }
    let count = entries.len();
    write_segment_index(logs_dir, entries.values())?;
    Ok(count)
}

/// Selects managed capture files whose indexed `[first_ts, last_ts]` overlaps `[start_ms, end_ms]`,
/// conservatively including any unindexed, stale, or timestamp-less files.
pub fn segments_for_range(logs_dir: &Path, start_ms: u64, end_ms: u64) -> Result<Vec<PathBuf>> {
    let files = managed_files(logs_dir)?;
    let index_map = read_segment_index_map(logs_dir);
    let mut selected = Vec::new();
    for (path, modified, size) in files {
        let mod_ms = system_time_ms(modified);
        let include = match relative_index_path(logs_dir, &path).and_then(|rel| index_map.get(&rel))
        {
            Some(entry) if entry.compressed_bytes == size && entry.modified_ms == mod_ms => {
                match (entry.first_ts, entry.last_ts) {
                    (Some(first), Some(last)) => last >= start_ms && first <= end_ms,
                    _ => true,
                }
            }
            _ => true,
        };
        if include {
            selected.push(path);
        }
    }
    selected.sort();
    Ok(selected)
}
