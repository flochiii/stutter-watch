//! Append-only, hash-chained audit log for MCP tool calls.
use crate::control::registry::Tier;
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

pub const AUDIT_FILE_NAME: &str = "mcp-audit.jsonl";
const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Allowed,
    Denied,
    RateLimited,
    Error,
    DryRun,
    Disabled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditEntry {
    pub schema_version: u32,
    pub seq: u64,
    pub ts_ms: i64,
    pub client: String,
    pub tool: String,
    pub tier: Tier,
    pub outcome: AuditOutcome,
    pub duration_ms: u64,
    pub args_summary: String,
    pub error: Option<String>,
    pub prev_hash: String,
    pub hash: String,
}

pub fn audit_path(logs_dir: &Path) -> PathBuf {
    logs_dir.join(AUDIT_FILE_NAME)
}

fn compute_entry_hash(entry: &AuditEntry) -> Result<String> {
    #[derive(Serialize)]
    struct HashPayload<'a> {
        schema_version: u32,
        seq: u64,
        ts_ms: i64,
        client: &'a str,
        tool: &'a str,
        tier: Tier,
        outcome: &'a AuditOutcome,
        duration_ms: u64,
        args_summary: &'a str,
        error: &'a Option<String>,
        prev_hash: &'a str,
    }
    let payload = serde_json::to_vec(&HashPayload {
        schema_version: entry.schema_version,
        seq: entry.seq,
        ts_ms: entry.ts_ms,
        client: &entry.client,
        tool: &entry.tool,
        tier: entry.tier,
        outcome: &entry.outcome,
        duration_ms: entry.duration_ms,
        args_summary: &entry.args_summary,
        error: &entry.error,
        prev_hash: &entry.prev_hash,
    })?;
    let digest = Sha256::digest(payload);
    Ok(format!("{digest:x}"))
}

fn read_last_link(path: &Path) -> (u64, String) {
    let Ok(file) = fs::File::open(path) else {
        return (0, ZERO_HASH.to_owned());
    };
    let reader = BufReader::new(file);
    let mut last: Option<AuditEntry> = None;
    for line in reader.lines().map_while(Result::ok) {
        if let Ok(entry) = serde_json::from_str::<AuditEntry>(&line) {
            last = Some(entry);
        }
    }
    match last {
        Some(entry) => (entry.seq, entry.hash),
        None => (0, ZERO_HASH.to_owned()),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn append(
    logs_dir: &Path,
    client: &str,
    tool: &str,
    tier: Tier,
    outcome: AuditOutcome,
    duration_ms: u64,
    args_summary: String,
    error: Option<String>,
) -> Result<AuditEntry> {
    fs::create_dir_all(logs_dir)?;
    let path = audit_path(logs_dir);
    let (prev_seq, prev_hash) = read_last_link(&path);
    let mut entry = AuditEntry {
        schema_version: 1,
        seq: prev_seq.saturating_add(1),
        ts_ms: Utc::now().timestamp_millis(),
        client: client.chars().take(128).collect(),
        tool: tool.chars().take(128).collect(),
        tier,
        outcome,
        duration_ms,
        args_summary,
        error: error.map(|e| e.chars().take(512).collect()),
        prev_hash,
        hash: String::new(),
    };
    entry.hash = compute_entry_hash(&entry)?;
    let mut line = serde_json::to_string(&entry)?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("Failed to open audit log {}", path.display()))?;
    file.write_all(line.as_bytes())?;
    file.flush()?;
    Ok(entry)
}

pub fn read_recent(logs_dir: &Path, limit: usize) -> Vec<AuditEntry> {
    let path = audit_path(logs_dir);
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::new(file);
    let mut entries: Vec<AuditEntry> = reader
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<AuditEntry>(&line).ok())
        .collect();
    let keep = limit.min(500);
    if entries.len() > keep {
        entries.drain(0..entries.len() - keep);
    }
    entries.reverse();
    entries
}

/// Verify the cryptographic hash chain of an existing audit log.
pub fn verify_chain(logs_dir: &Path) -> Result<(u64, bool)> {
    let path = audit_path(logs_dir);
    let Ok(file) = fs::File::open(path) else {
        return Ok((0, true));
    };
    let reader = BufReader::new(file);
    let mut expected_prev = ZERO_HASH.to_owned();
    let mut expected_seq = 1u64;
    let mut count = 0u64;
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let entry: AuditEntry = serde_json::from_str(&line)?;
        if entry.seq != expected_seq || entry.prev_hash != expected_prev {
            return Ok((count, false));
        }
        let computed = compute_entry_hash(&entry)?;
        if computed != entry.hash {
            return Ok((count, false));
        }
        expected_prev = entry.hash;
        expected_seq = expected_seq.saturating_add(1);
        count = count.saturating_add(1);
    }
    Ok((count, true))
}
