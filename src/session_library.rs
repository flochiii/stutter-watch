//! Local capture annotations and recoverable catalog. Exported entries contain no paths.
use crate::analysis::AnalysisOptions;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_FILES: usize = 4096;
const MAX_SIDECAR: u64 = 2 * 1024 * 1024;
const MAX_CAPTURE: u64 = 512 * 1024 * 1024;
const MAX_REFRESH_HASH_BYTES: u64 = 512 * 1024 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureMetadata {
    pub name: String,
    pub target: String,
    pub notes: String,
    pub scenes: Vec<String>,
    pub hardware: String,
    pub os: String,
    pub driver: String,
    pub power_mode: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NamedRegion {
    pub name: String,
    pub start_ms: f64,
    pub end_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureProfile {
    pub name: String,
    pub selected_sources: Vec<String>,
    pub target_fps: f64,
    pub analysis_options: AnalysisOptions,
}
impl Default for CaptureProfile {
    fn default() -> Self {
        Self {
            name: String::new(),
            selected_sources: Vec::new(),
            target_fps: 60.0,
            analysis_options: AnalysisOptions::default(),
        }
    }
}
impl CaptureProfile {
    pub fn options(&self) -> AnalysisOptions {
        let mut options = self.analysis_options.clone();
        options.target_fps = self.target_fps;
        options.selected_sources = self.selected_sources.clone();
        options
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryFilter {
    pub query: String,
    pub target: Option<String>,
    pub scene: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaptureEntry {
    pub id: String,
    pub metadata: CaptureMetadata,
    pub regions: Vec<NamedRegion>,
    pub bytes: u64,
    pub modified_ms: u64,
    #[serde(default)]
    pub summary: String,
    #[serde(default = "default_segments")]
    pub segments: usize,
}
fn default_segments() -> usize {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct IndexEntry {
    id: String,
    relative_path: PathBuf,
    bytes: u64,
    modified_ms: u64,
    #[serde(default)]
    summary: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CachedSidecar {
    #[serde(default)]
    meta_mtime_ms: u64,
    #[serde(default)]
    regions_mtime_ms: u64,
    #[serde(default)]
    metadata: CaptureMetadata,
    #[serde(default)]
    regions: Vec<NamedRegion>,
}

pub struct SessionLibrary {
    root: PathBuf,
    sidecars: PathBuf,
}

impl SessionLibrary {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let root = root.canonicalize()?;
        let sidecars = root.join(".session-library");
        ensure_no_symlink(&sidecars)?;
        fs::create_dir_all(&sidecars)?;
        Ok(Self { root, sidecars })
    }

    fn annotation_path(&self, id: &str, suffix: &str) -> Result<PathBuf> {
        validate_id(id)?;
        let path = self.sidecars.join(format!("{id}.{suffix}.json"));
        ensure_no_symlink(&path)?;
        Ok(path)
    }

    pub fn load_metadata(&self, id: &str) -> Result<CaptureMetadata> {
        let path = self.annotation_path(id, "metadata")?;
        let value: CaptureMetadata = load_or_default(&path)?;
        validate_metadata(&value)?;
        Ok(value)
    }
    pub fn save_metadata(&self, id: &str, metadata: &CaptureMetadata) -> Result<()> {
        validate_metadata(metadata)?;
        atomic_json(&self.annotation_path(id, "metadata")?, metadata)
    }
    pub fn load_regions(&self, id: &str) -> Result<Vec<NamedRegion>> {
        let value: Vec<NamedRegion> = load_or_default(&self.annotation_path(id, "regions")?)?;
        validate_regions(&value)?;
        Ok(value)
    }
    pub fn save_regions(&self, id: &str, regions: &[NamedRegion]) -> Result<()> {
        validate_regions(regions)?;
        atomic_json(&self.annotation_path(id, "regions")?, regions)
    }
    pub fn delete(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let paths = self.resolve_group(id)?;
        for path in paths {
            ensure_no_symlink(&path)?;
            let resolved = path.canonicalize()?;
            ensure!(
                resolved.starts_with(&self.root),
                "Capture must remain inside its library"
            );
            fs::remove_file(&resolved)
                .with_context(|| format!("Unable to delete capture {}", resolved.display()))?;
        }
        for suffix in ["metadata", "regions"] {
            let sidecar = self.annotation_path(id, suffix)?;
            match fs::remove_file(&sidecar) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let _ = self.refresh()?;
        Ok(())
    }
    pub fn load_profile(&self, name: &str) -> Result<CaptureProfile> {
        validate_profile_key(name)?;
        let path = self.sidecars.join(format!("profile-{name}.json"));
        ensure_no_symlink(&path)?;
        let profile: CaptureProfile = load_json(&path)?;
        validate_profile(&profile)?;
        Ok(profile)
    }
    pub fn save_profile(&self, name: &str, profile: &CaptureProfile) -> Result<()> {
        validate_profile_key(name)?;
        validate_profile(profile)?;
        let path = self.sidecars.join(format!("profile-{name}.json"));
        ensure_no_symlink(&path)?;
        atomic_json(&path, profile)
    }
    pub fn profiles(&self) -> Result<Vec<CaptureProfile>> {
        let mut result = Vec::new();
        for entry in fs::read_dir(&self.sidecars)?.take(MAX_FILES + 1) {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(key) = name
                .strip_prefix("profile-")
                .and_then(|s| s.strip_suffix(".json"))
            {
                if result.len() >= 256 {
                    anyhow::bail!("Profile limit exceeded");
                }
                if let Ok(profile) = self.load_profile(key) {
                    result.push(profile);
                }
            }
        }
        result.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(result)
    }
    pub fn resolve(&self, id: &str) -> Result<PathBuf> {
        validate_id(id)?;
        self.refresh()?
            .into_iter()
            .find(|e| e.id == id)
            .map(|e| self.safe_capture_path(&e.relative_path))
            .transpose()?
            .context("Capture is unavailable")
    }
    pub fn resolve_group(&self, id: &str) -> Result<Vec<PathBuf>> {
        validate_id(id)?;
        let items = self.refresh()?;
        for (group_id, _, _, _, _, members) in group_entries(items.clone()) {
            if group_id == id {
                return members
                    .into_iter()
                    .map(|m| self.safe_capture_path(&m.relative_path))
                    .collect();
            }
        }
        if let Some(item) = items.into_iter().find(|e| e.id == id) {
            return Ok(vec![self.safe_capture_path(&item.relative_path)?]);
        }
        anyhow::bail!("Capture is unavailable (rotated or removed; refresh list)")
    }
    pub fn list(&self, filter: &LibraryFilter) -> Result<Vec<CaptureEntry>> {
        ensure!(filter.query.len() <= 4096, "Search is too long");
        let query = filter.query.to_lowercase();
        let cache_path = self.sidecars.join("sidecar_cache.json");
        ensure_no_symlink(&cache_path)?;
        let mut sidecar_cache: BTreeMap<String, CachedSidecar> =
            load_json(&cache_path).unwrap_or_default();
        let mut dirty = false;
        let mut result = Vec::new();
        for (id, bytes, modified_ms, summary, segments, _) in group_entries(self.refresh()?) {
            let meta_path = self.annotation_path(&id, "metadata")?;
            let regions_path = self.annotation_path(&id, "regions")?;
            let meta_mtime = file_mtime_ms(&meta_path);
            let regions_mtime = file_mtime_ms(&regions_path);
            let (metadata, regions) = match sidecar_cache.get(&id) {
                Some(entry)
                    if entry.meta_mtime_ms == meta_mtime
                        && entry.regions_mtime_ms == regions_mtime =>
                {
                    (entry.metadata.clone(), entry.regions.clone())
                }
                _ => {
                    let metadata = self.load_metadata(&id).unwrap_or_default();
                    let regions = self.load_regions(&id).unwrap_or_default();
                    sidecar_cache.insert(
                        id.clone(),
                        CachedSidecar {
                            meta_mtime_ms: meta_mtime,
                            regions_mtime_ms: regions_mtime,
                            metadata: metadata.clone(),
                            regions: regions.clone(),
                        },
                    );
                    dirty = true;
                    (metadata, regions)
                }
            };
            let matches = filter
                .target
                .as_ref()
                .is_none_or(|v| metadata.target.eq_ignore_ascii_case(v))
                && filter
                    .scene
                    .as_ref()
                    .is_none_or(|v| metadata.scenes.iter().any(|s| s.eq_ignore_ascii_case(v)));
            let when = chrono::DateTime::from_timestamp_millis(modified_ms as i64)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            let searchable = format!(
                "{} {} {} {} {} {} {} {} {} {}",
                metadata.name,
                metadata.target,
                metadata.notes,
                metadata.scenes.join(" "),
                metadata.hardware,
                metadata.os,
                metadata.driver,
                metadata.power_mode,
                when,
                summary
            )
            .to_lowercase();
            if matches && (query.is_empty() || searchable.contains(&query)) {
                result.push(CaptureEntry {
                    regions,
                    id,
                    metadata,
                    bytes,
                    modified_ms,
                    summary,
                    segments,
                });
            }
        }
        if dirty {
            let _ = atomic_json(&cache_path, &sidecar_cache);
        }
        result.sort_by_key(|e| std::cmp::Reverse(e.modified_ms));
        Ok(result)
    }
    fn safe_capture_path(&self, relative: &Path) -> Result<PathBuf> {
        ensure!(
            !relative.as_os_str().is_empty()
                && relative
                    .components()
                    .all(|p| matches!(p, Component::Normal(_))),
            "Invalid capture path"
        );
        let path = self.root.join(relative);
        ensure_no_symlink(&path)?;
        let resolved = path.canonicalize()?;
        ensure!(
            resolved.starts_with(&self.root) && resolved.is_file(),
            "Capture must remain inside its library"
        );
        Ok(resolved)
    }
    fn refresh(&self) -> Result<Vec<IndexEntry>> {
        let index_path = self.sidecars.join("index.json");
        ensure_no_symlink(&index_path)?;
        // The index is disposable; annotations are independent of its health.
        let cached: Vec<IndexEntry> = load_json(&index_path).unwrap_or_default();
        let cache: BTreeMap<_, _> = cached
            .into_iter()
            .take(MAX_FILES)
            .filter(|e| validate_id(&e.id).is_ok())
            .map(|e| (e.relative_path.clone(), e))
            .collect();
        let mut files = Vec::new();
        let mut hashed_bytes = 0u64;
        for directory in [
            &self.root,
            &self.root.join("protected"),
            &self.root.join("incidents"),
        ] {
            if !directory.exists() {
                continue;
            }
            ensure_no_symlink(directory)?;
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if !entry.file_type()?.is_file()
                    || !(name.ends_with(".jsonl") || name.ends_with(".jsonl.lz4"))
                {
                    continue;
                }
                ensure!(
                    files.len() < MAX_FILES,
                    "Capture library exceeds 4096 files"
                );
                let path = entry.path();
                let metadata = entry.metadata()?;
                ensure!(
                    metadata.len() <= MAX_CAPTURE,
                    "Capture exceeds the library size bound"
                );
                let relative = path.strip_prefix(&self.root)?.to_path_buf();
                self.safe_capture_path(&relative)?;
                let modified_ms = metadata
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .min(u64::MAX as u128) as u64;
                if let Some(old) = cache.get(&relative).filter(|e| {
                    e.bytes == metadata.len()
                        && e.modified_ms == modified_ms
                        && !e.summary.is_empty()
                }) {
                    files.push(old.clone());
                } else if hashed_bytes.saturating_add(metadata.len()) <= MAX_REFRESH_HASH_BYTES {
                    hashed_bytes = hashed_bytes.saturating_add(metadata.len());
                    files.push(IndexEntry {
                        id: capture_id(&path)?,
                        relative_path: relative,
                        bytes: metadata.len(),
                        modified_ms,
                        summary: quick_capture_summary(&path),
                    });
                }
            }
        }
        // Stable content identity collapses duplicate copies without changing annotations.
        files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        let mut seen = std::collections::BTreeSet::new();
        files.retain(|e| seen.insert(e.id.clone()));
        atomic_json(&index_path, &files)?;
        Ok(files)
    }
}

pub fn capture_id(path: &Path) -> Result<String> {
    ensure!(
        path.metadata()?.len() <= MAX_CAPTURE,
        "Capture exceeds 512 MiB"
    );
    let mut reader = File::open(path)?.take(MAX_CAPTURE + 1);
    let mut digest = Sha256::new();
    let mut buffer = [0; 65536];
    let mut bytes = 0u64;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        ensure!(bytes <= MAX_CAPTURE, "Capture grew beyond 512 MiB");
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn quick_capture_summary(path: &Path) -> String {
    use std::io::BufRead;
    let Ok(reader) = crate::storage::decoded_reader(path) else {
        return "continuous".into();
    };
    let mut lines = std::io::BufReader::new(reader.take(2 * 1024 * 1024)).lines();
    let mut manual = false;
    let mut imported = false;
    let mut has_frames = false;
    let mut flags = 0u16;
    for line in lines.by_ref().take(2000).flatten() {
        if let Ok(record) = serde_json::from_str::<crate::model::Record>(&line) {
            match record {
                crate::model::Record::Incident(i) => {
                    if i.protected || i.triggers.iter().any(|t| t.reason == "manual") {
                        manual = true;
                    }
                    for trigger in &i.triggers {
                        flags |= crate::assessment::reason_flag(&trigger.reason);
                    }
                }
                crate::model::Record::Sample(s) => {
                    if s.frames.fps.is_some() || s.frames.frame_time_ms.is_some() {
                        has_frames = true;
                    }
                }
                crate::model::Record::ExternalFrame { .. } => has_frames = true,
                crate::model::Record::ExternalLog { .. } => imported = true,
                _ => {}
            }
        }
    }
    if manual {
        "manual".into()
    } else if flags != 0 {
        format!("incident:{flags}")
    } else if imported {
        "imported".into()
    } else if has_frames {
        "frames".into()
    } else {
        "continuous".into()
    }
}

fn parse_continuous_segment(relative: &Path) -> Option<(u64, u32, u64)> {
    if relative.components().count() != 1 {
        return None;
    }
    let name = relative.file_name()?.to_str()?;
    let stem = name
        .strip_suffix(".jsonl.lz4")
        .or_else(|| name.strip_suffix(".jsonl"))?;
    let rest = stem.strip_prefix("stutter-")?;
    let mut parts = rest.split('-');
    let ts: u64 = parts.next()?.parse().ok()?;
    let pid: u32 = parts.next()?.parse().ok()?;
    let serial: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((ts, pid, serial))
}

type GroupedEntry = (String, u64, u64, String, usize, Vec<IndexEntry>);
type BucketItems = Vec<(u64, u64, IndexEntry)>;

fn group_entries(items: Vec<IndexEntry>) -> Vec<GroupedEntry> {
    let mut singles = Vec::new();
    let mut buckets: BTreeMap<(u32, u64), BucketItems> = BTreeMap::new();
    for item in items {
        let is_plain_continuous = matches!(item.summary.as_str(), "continuous" | "frames" | "");
        if is_plain_continuous
            && let Some((ts, pid, serial)) = parse_continuous_segment(&item.relative_path)
        {
            buckets
                .entry((pid, ts / 600_000))
                .or_default()
                .push((ts, serial, item));
        } else {
            singles.push((
                item.id.clone(),
                item.bytes,
                item.modified_ms,
                item.summary.clone(),
                1usize,
                vec![item],
            ));
        }
    }
    for ((pid, bucket), mut list) in buckets {
        list.sort_by_key(|(ts, serial, _)| (*ts, *serial));
        let mut digest = Sha256::new();
        digest.update(format!("session:{pid}:{bucket}").as_bytes());
        let id = format!("{:x}", digest.finalize());
        let mut bytes = 0u64;
        let mut modified_ms = 0u64;
        let mut has_frames = false;
        let mut members = Vec::with_capacity(list.len());
        for (_, _, item) in list {
            bytes = bytes.saturating_add(item.bytes);
            modified_ms = modified_ms.max(item.modified_ms);
            if item.summary == "frames" {
                has_frames = true;
            }
            members.push(item);
        }
        let summary = if has_frames { "frames" } else { "continuous" }.into();
        let count = members.len();
        singles.push((id, bytes, modified_ms, summary, count, members));
    }
    singles
}

pub fn validate_metadata(value: &CaptureMetadata) -> Result<()> {
    for field in [
        &value.name,
        &value.target,
        &value.hardware,
        &value.os,
        &value.driver,
        &value.power_mode,
    ] {
        validate_text(field, 1024)?;
    }
    validate_text(&value.notes, 32768)?;
    ensure!(value.scenes.len() <= 128, "Too many scene labels");
    for scene in &value.scenes {
        validate_text(scene, 256)?;
    }
    Ok(())
}
fn validate_regions(regions: &[NamedRegion]) -> Result<()> {
    ensure!(regions.len() <= 256, "Too many named regions");
    for region in regions {
        validate_text(&region.name, 256)?;
        ensure!(
            !region.name.trim().is_empty()
                && region.start_ms.is_finite()
                && region.end_ms.is_finite()
                && region.start_ms >= 0.0
                && region.end_ms > region.start_ms,
            "Invalid named region"
        );
    }
    Ok(())
}
fn validate_profile(profile: &CaptureProfile) -> Result<()> {
    validate_text(&profile.name, 256)?;
    ensure!(
        profile.target_fps.is_finite() && (1.0..=10000.0).contains(&profile.target_fps),
        "Invalid target FPS"
    );
    ensure!(
        profile.selected_sources.len() <= 128,
        "Too many selected sources"
    );
    for source in &profile.selected_sources {
        validate_text(source, 128)?;
    }
    profile.options().validate()
}
fn validate_text(text: &str, limit: usize) -> Result<()> {
    ensure!(
        text.len() <= limit
            && !text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t' && c != '\r'),
        "Text is too long or contains control characters"
    );
    Ok(())
}
fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 64
            && id
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "Invalid capture ID"
    );
    Ok(())
}
fn validate_profile_key(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "Profile key must contain 1 to 64 letters, digits, hyphens or underscores"
    );
    Ok(())
}
fn file_mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
fn ensure_no_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure!(
            !metadata.file_type().is_symlink(),
            "Library paths must not be symbolic links"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    ensure_no_symlink(path)?;
    ensure!(
        path.metadata()?.len() <= MAX_SIDECAR,
        "Sidecar exceeds 2 MiB"
    );
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_SIDECAR + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_SIDECAR,
        "Sidecar grew beyond 2 MiB"
    );
    Ok(serde_json::from_slice(&bytes)?)
}
fn load_or_default<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    if !path.exists() {
        return Ok(T::default());
    }
    load_json(path)
}
fn atomic_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    ensure!(bytes.len() as u64 <= MAX_SIDECAR, "Sidecar exceeds 2 MiB");
    let temporary = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_regions_profiles_survive_index_damage_and_filter() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("capture.jsonl"),
            b"{\"type\":\"event\",\"ts_ms\":0,\"name\":\"x\",\"detail\":\"\"}\n",
        )
        .unwrap();
        let library = SessionLibrary::new(temp.path()).unwrap();
        let entries = library.list(&LibraryFilter::default()).unwrap();
        let id = &entries[0].id;
        let metadata = CaptureMetadata {
            name: "Run 1".into(),
            target: "Synthetic game".into(),
            scenes: vec!["Opening".into()],
            ..Default::default()
        };
        library.save_metadata(id, &metadata).unwrap();
        library.save_metadata(id, &metadata).unwrap();
        library
            .save_regions(
                id,
                &[NamedRegion {
                    name: "Opening".into(),
                    start_ms: 0.0,
                    end_ms: 500.0,
                }],
            )
            .unwrap();
        let profile = CaptureProfile {
            name: "Fast".into(),
            target_fps: 120.0,
            ..Default::default()
        };
        library.save_profile("fast", &profile).unwrap();
        assert_eq!(
            library.load_profile("fast").unwrap().options().target_fps,
            120.0
        );
        fs::write(library.sidecars.join("index.json"), b"broken").unwrap();
        let filtered = library
            .list(&LibraryFilter {
                query: "run".into(),
                scene: Some("opening".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].metadata, metadata);
        assert_eq!(filtered[0].regions.len(), 1);
        assert!(library.resolve(id).unwrap().is_file());
        assert!(
            !serde_json::to_string(&filtered)
                .unwrap()
                .contains(&temp.path().to_string_lossy().to_string())
        );
    }
    #[test]
    fn rejects_traversal_nonfinite_regions_and_invalid_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let library = SessionLibrary::new(temp.path()).unwrap();
        assert!(
            library
                .save_metadata("../secret", &CaptureMetadata::default())
                .is_err()
        );
        assert!(library.load_profile("../secret").is_err());
        assert!(
            library
                .save_regions(
                    &"a".repeat(64),
                    &[NamedRegion {
                        name: "x".into(),
                        start_ms: f64::NAN,
                        end_ms: 3.0
                    }]
                )
                .is_err()
        );
        assert!(
            library
                .save_profile(
                    "test",
                    &CaptureProfile {
                        target_fps: 0.0,
                        ..Default::default()
                    }
                )
                .is_err()
        );
    }
    #[test]
    fn deletes_capture_files_and_sidecars_and_rejects_traversal() {
        let temp = tempfile::tempdir().unwrap();
        let library = SessionLibrary::new(temp.path()).unwrap();
        let capture = temp.path().join("protected/manual-test.jsonl");
        fs::create_dir_all(capture.parent().unwrap()).unwrap();
        fs::write(
            &capture,
            b"{\"Event\":{\"ts_ms\":1,\"name\":\"mark\",\"detail\":\"manual\"}}\n",
        )
        .unwrap();
        let entries = library.list(&LibraryFilter::default()).unwrap();
        assert_eq!(entries.len(), 1);
        let id = entries[0].id.clone();
        library
            .save_metadata(
                &id,
                &CaptureMetadata {
                    name: "To delete".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        library
            .save_regions(
                &id,
                &[NamedRegion {
                    name: "Seg".into(),
                    start_ms: 0.0,
                    end_ms: 10.0,
                }],
            )
            .unwrap();
        assert!(library.delete("../secret").is_err());
        library.delete(&id).unwrap();
        assert!(!capture.exists());
        assert!(library.list(&LibraryFilter::default()).unwrap().is_empty());
        assert_eq!(
            library.load_metadata(&id).unwrap(),
            CaptureMetadata::default()
        );
        assert!(library.load_regions(&id).unwrap().is_empty());
    }
}
