use crate::{config::Config, detector::Pending};
use anyhow::Result;
use std::{
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
};

pub use core_storage::{
    CompressionResult, KEY_FILE_NAME, LOG_EXT, SegmentIndexEntry, StorageConfig, SwlogWriter,
    Usage, compress_history, decoded_reader, free_bytes, incident_header, managed_files,
    rebuild_segment_index_with, segments_for_range, set_master_key_override, summarize,
};

pub struct Storage(pub core_storage::Storage);

impl Deref for Storage {
    type Target = core_storage::Storage;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Storage {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Storage {
    pub fn new(config: &Config) -> Result<Self> {
        Ok(Self(core_storage::Storage::new(&Self::settings(config))?))
    }

    pub fn open_prepared(config: &Config) -> Result<Self> {
        Ok(Self(core_storage::Storage::open_prepared(
            &Self::settings(config),
        )?))
    }

    fn settings(config: &Config) -> StorageConfig {
        StorageConfig {
            logs_dir: config.logs_dir.clone(),
            rotate_mb: config.rotate_mb,
            ordinary_budget_bytes: config.history.ordinary_budget_bytes,
            retention_hours: config.history.retention_hours,
            reserve_free_bytes: config.history.reserve_free_bytes,
            mode: config.history.mode,
            summary_seconds: config.history.summary_seconds,
        }
    }

    pub fn incident(&mut self, pending: &Pending) -> Result<PathBuf> {
        self.0.incident(&pending.header, &pending.samples)
    }
}

/// Rebuilds `index.jsonl` from all managed capture files in `logs_dir`.
pub fn rebuild_segment_index(logs_dir: &Path) -> Result<usize> {
    core_storage::rebuild_segment_index_with(logs_dir, |p, visit| {
        crate::analysis::read_records_tolerant(p, visit).map(|s| s.records)
    })
}
