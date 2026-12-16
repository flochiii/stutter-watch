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
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

const MAX_CATALOG_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SIDECAR: u64 = 2 * 1024 * 1024;
const MAX_CAPTURE: u64 = 512 * 1024 * 1024;
const MAX_REFRESH_HASH_BYTES: u64 = 512 * 1024 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(0);
static REFRESH_CACHE: OnceLock<Mutex<Option<RefreshCache>>> = OnceLock::new();

struct RefreshCache {
    root: PathBuf,
    stamp: Vec<Option<(SystemTime, u64)>>,
    refreshed: Instant,
    entries: Vec<IndexEntry>,
    groups: Vec<GroupedEntry>,
}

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
    /// A provisional row is visible while its content identity is being indexed.
    #[serde(default)]
    pub indexing: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LibraryPage {
    pub captures: Vec<CaptureEntry>,
    pub total: usize,
    pub next_offset: Option<usize>,
    pub indexing_count: usize,
}
fn default_segments() -> usize {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
        for entry in fs::read_dir(&self.sidecars)? {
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
        Ok(self.list_impl(filter, 0, usize::MAX)?.captures)
    }

    pub fn entry(&self, id: &str) -> Result<CaptureEntry> {
        validate_id(id)?;
        let (_, bytes, modified_ms, summary, segments, _) = self
            .grouped()?
            .into_iter()
            .find(|entry| entry.0 == id)
            .context("Capture is unavailable")?;
        Ok(CaptureEntry {
            id: id.into(),
            bytes,
            modified_ms,
            summary,
            segments,
            indexing: false,
            metadata: self.load_metadata(id)?,
            regions: self.load_regions(id)?,
        })
    }

    /// List a bounded page without loading annotations outside an unfiltered page.
    pub fn list_page(
        &self,
        filter: &LibraryFilter,
        offset: usize,
        limit: usize,
    ) -> Result<LibraryPage> {
        ensure!((1..=500).contains(&limit), "Page size must be 1..500");
        self.list_impl(filter, offset, limit)
    }

    fn list_impl(
        &self,
        filter: &LibraryFilter,
        offset: usize,
        limit: usize,
    ) -> Result<LibraryPage> {
        ensure!(filter.query.len() <= 4096, "Search is too long");
        let query = filter.query.to_lowercase();
        let cache_path = self.sidecars.join("sidecar_cache.json");
        ensure_no_symlink(&cache_path)?;
        let mut sidecar_cache: BTreeMap<String, CachedSidecar> =
            load_json_limited(&cache_path, MAX_CATALOG_BYTES).unwrap_or_default();
        let mut dirty = false;
        let mut result = Vec::new();
        let groups = self.grouped()?;
        let live: std::collections::BTreeSet<_> =
            groups.iter().map(|entry| entry.0.as_str()).collect();
        let old_cache_len = sidecar_cache.len();
        sidecar_cache.retain(|id, _| live.contains(id.as_str()));
        dirty |= old_cache_len != sidecar_cache.len();
        let indexing_count = groups
            .iter()
            .filter(|g| g.0.starts_with("pending:"))
            .count();
        let unfiltered =
            filter.query.is_empty() && filter.target.is_none() && filter.scene.is_none();
        let mut total = 0usize;
        for (id, bytes, modified_ms, summary, segments, _) in groups {
            if unfiltered {
                let position = total;
                total += 1;
                if position < offset || result.len() >= limit {
                    continue;
                }
            }
            let indexing = id.starts_with("pending:");
            if indexing {
                if !unfiltered {
                    if filter.target.is_some()
                        || filter.scene.is_some()
                        || (!query.is_empty() && !summary.contains(&query))
                    {
                        continue;
                    }
                    let position = total;
                    total += 1;
                    if position < offset || result.len() >= limit {
                        continue;
                    }
                }
                result.push(CaptureEntry {
                    id,
                    metadata: CaptureMetadata::default(),
                    regions: Vec::new(),
                    bytes,
                    modified_ms,
                    summary,
                    segments,
                    indexing: true,
                });
                continue;
            }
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
                        .format("%Y-%m-%d %H:%M:%S")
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
                if !unfiltered {
                    let position = total;
                    total += 1;
                    if position < offset || result.len() >= limit {
                        continue;
                    }
                }
                result.push(CaptureEntry {
                    regions,
                    id,
                    metadata,
                    bytes,
                    modified_ms,
                    summary,
                    segments,
                    indexing,
                });
            }
        }
        if dirty {
            let _ = atomic_json_limited(&cache_path, &sidecar_cache, MAX_CATALOG_BYTES);
        }
        let next_offset = offset
            .checked_add(result.len())
            .filter(|next| *next < total);
        Ok(LibraryPage {
            captures: result,
            total,
            next_offset,
            indexing_count,
        })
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
        for ancestor in path.ancestors().take_while(|p| p.starts_with(&self.root)) {
            ensure_no_symlink(ancestor)?;
        }
        let resolved = path.canonicalize()?;
        ensure!(
            resolved.starts_with(&self.root) && resolved.is_file(),
            "Capture must remain inside its library"
        );
        Ok(resolved)
    }
    fn catalog_stamp(&self) -> Vec<Option<(SystemTime, u64)>> {
        [
            &self.root,
            &self.root.join("protected"),
            &self.root.join("incidents"),
            &self.sidecars.join("index.json"),
        ]
        .iter()
        .map(|path| {
            fs::symlink_metadata(path).ok().and_then(|metadata| {
                metadata
                    .modified()
                    .ok()
                    .map(|modified| (modified, metadata.len()))
            })
        })
        .collect()
    }

    fn refresh(&self) -> Result<Vec<IndexEntry>> {
        let cache = REFRESH_CACHE.get_or_init(|| Mutex::new(None));
        let stamp = self.catalog_stamp();
        if let Some(cached) = cache.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
            && cached.root == self.root
            && cached.stamp == stamp
            && cached.refreshed.elapsed() < Duration::from_secs(2)
        {
            return Ok(cached.entries.clone());
        }
        let entries = self.refresh_with_hash_budget(MAX_REFRESH_HASH_BYTES)?;
        let mut groups = group_entries(entries.clone());
        groups.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        *cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(RefreshCache {
            root: self.root.clone(),
            stamp: self.catalog_stamp(),
            refreshed: Instant::now(),
            entries: entries.clone(),
            groups,
        });
        Ok(entries)
    }

    fn grouped(&self) -> Result<Vec<GroupedEntry>> {
        let entries = self.refresh()?;
        if let Some(cached) = REFRESH_CACHE.get().and_then(|cache| {
            cache.lock().ok().and_then(|guard| {
                guard
                    .as_ref()
                    .filter(|value| value.root == self.root)
                    .map(|value| value.groups.clone())
            })
        }) {
            return Ok(cached);
        }
        let mut groups = group_entries(entries);
        groups.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        Ok(groups)
    }

    fn refresh_with_hash_budget(&self, hash_budget: u64) -> Result<Vec<IndexEntry>> {
        let index_path = self.sidecars.join("index.json");
        ensure_no_symlink(&index_path)?;
        // Persist every discovered path, including pending work. A hash budget
        // limits this pass rather than truncating the durable catalog.
        let cached: Vec<IndexEntry> =
            load_json_limited(&index_path, MAX_CATALOG_BYTES).unwrap_or_default();
        let cache: BTreeMap<_, _> = cached
            .iter()
            .filter(|e| validate_id(&e.id).is_ok() || e.id.starts_with("pending:"))
            .cloned()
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
                        && validate_id(&e.id).is_ok()
                }) {
                    files.push(old.clone());
                } else if hashed_bytes.saturating_add(metadata.len()) <= hash_budget {
                    hashed_bytes = hashed_bytes.saturating_add(metadata.len());
                    files.push(IndexEntry {
                        id: capture_id(&path)?,
                        relative_path: relative,
                        bytes: metadata.len(),
                        modified_ms,
                        summary: quick_capture_summary(&path),
                    });
                } else {
                    let pending_id = format!(
                        "pending:{:x}",
                        Sha256::digest(relative.as_os_str().as_encoded_bytes())
                    );
                    files.push(IndexEntry {
                        id: pending_id,
                        relative_path: relative,
                        bytes: metadata.len(),
                        modified_ms,
                        summary: "indexing".into(),
                    });
                }
            }
        }
        files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        if files != cached {
            atomic_json_limited(&index_path, &files, MAX_CATALOG_BYTES)?;
        }
        // Keep all paths in the index so duplicate copies are not rehashed.
        // The public catalog retains the existing content-identity semantics.
        let mut seen = std::collections::BTreeSet::new();
        files.retain(|e| seen.insert(e.id.clone()));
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
            !is_link_or_reparse(&metadata),
            "Library paths must not be symbolic links"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    load_json_limited(path, MAX_SIDECAR)
}
fn load_json_limited<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
    ensure_no_symlink(path)?;
    ensure!(
        path.metadata()?.len() <= limit,
        "Catalog or sidecar exceeds its size bound"
    );
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Catalog or sidecar grew beyond its size bound"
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
    atomic_json_limited(path, value, MAX_SIDECAR)
}
fn atomic_json_limited<T: Serialize + ?Sized>(path: &Path, value: &T, limit: u64) -> Result<()> {
    ensure_no_symlink(path)?;
    let bytes = serde_json::to_vec_pretty(value)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Catalog or sidecar exceeds its size bound"
    );
    let temporary = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let mut created = false;
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        created = true;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() && created {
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

#[cfg(test)]
mod catalog_regressions {
    use super::*;

    #[test]
    fn exhausted_hash_pass_preserves_completed_entries_and_visible_pending_work() {
        let temporary = tempfile::tempdir().unwrap();
        let library = SessionLibrary::new(temporary.path()).unwrap();
        fs::write(temporary.path().join("a.jsonl"), b"aaaa").unwrap();
        fs::write(temporary.path().join("b.jsonl"), b"bbbb").unwrap();
        fs::write(temporary.path().join("c.jsonl"), b"cccc").unwrap();
        let first = library.refresh_with_hash_budget(4).unwrap();
        assert_eq!(first.len(), 3);
        assert_eq!(
            first.iter().filter(|e| validate_id(&e.id).is_ok()).count(),
            1
        );
        let completed = first.iter().find(|e| validate_id(&e.id).is_ok()).unwrap();
        let id = completed.id.clone();
        library
            .save_metadata(
                &id,
                &CaptureMetadata {
                    name: "Preserved".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let second = library.refresh_with_hash_budget(4).unwrap();
        assert_eq!(second.len(), 3);
        assert_eq!(
            second.iter().filter(|e| validate_id(&e.id).is_ok()).count(),
            2
        );
        assert!(second.iter().any(|e| e.id == id));
        assert_eq!(library.load_metadata(&id).unwrap().name, "Preserved");
        let final_pass = library.refresh_with_hash_budget(4).unwrap();
        assert_eq!(final_pass.len(), 3);
        assert!(final_pass.iter().all(|e| validate_id(&e.id).is_ok()));
        let persisted: Vec<IndexEntry> =
            load_json_limited(&library.sidecars.join("index.json"), MAX_CATALOG_BYTES).unwrap();
        assert_eq!(persisted.len(), 3);
        for pending in first.iter().filter(|e| e.id.starts_with("pending:")) {
            assert!(library.resolve(&pending.id).is_err());
        }
    }

    #[test]
    fn more_than_4096_captures_remain_accessible_in_bounded_pages() {
        let temporary = tempfile::tempdir().unwrap();
        for index in 0..4098 {
            fs::write(
                temporary.path().join(format!("capture-{index}.jsonl")),
                format!("capture {index}"),
            )
            .unwrap();
        }
        let library = SessionLibrary::new(temporary.path()).unwrap();
        let first = library
            .list_page(&LibraryFilter::default(), 0, 200)
            .unwrap();
        assert_eq!(first.total, 4098);
        assert_eq!(first.captures.len(), 200);
        assert_eq!(first.next_offset, Some(200));
        let last = library
            .list_page(&LibraryFilter::default(), 4000, 200)
            .unwrap();
        assert_eq!(last.captures.len(), 98);
        assert_eq!(last.next_offset, None);
        assert!(last.captures.iter().all(|e| !e.indexing));
        assert_eq!(library.list(&LibraryFilter::default()).unwrap().len(), 4098);
        assert!(
            library
                .list_page(&LibraryFilter::default(), 0, 501)
                .is_err()
        );
    }
}
