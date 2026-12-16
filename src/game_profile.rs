//! User overrides for the small per-process game classification table.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// An explicit per-program choice. `NotGame` takes priority over signal scoring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameProfile {
    Game,
    NotGame,
}

/// Canonical key used by the config map and shared by Windows and Linux.
/// The key is the executable basename without a trailing `.exe`, in lowercase.
pub fn canonical_program_key(program: &str) -> Option<String> {
    let basename = program.trim().rsplit(['/', '\\']).next()?.trim();
    let stem = if basename
        .get(basename.len().saturating_sub(4)..)
        .is_some_and(|extension| extension.eq_ignore_ascii_case(".exe"))
    {
        &basename[..basename.len() - 4]
    } else {
        basename
    }
    .trim();
    let normalized = stem.to_lowercase();
    if stem.is_empty()
        || normalized.len() > 128
        || stem
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
        || stem == "."
        || stem == ".."
    {
        return None;
    }
    Some(normalized)
}

pub fn validate_key(key: &str) -> Result<()> {
    let canonical = canonical_program_key(key);
    ensure!(
        canonical.as_deref() == Some(key),
        "Game profile keys must be canonical executable basenames"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_windows_and_linux_program_paths() {
        assert_eq!(
            canonical_program_key(r"C:\Games\CS2.EXE").as_deref(),
            Some("cs2")
        );
        assert_eq!(
            canonical_program_key("/usr/bin/Steam").as_deref(),
            Some("steam")
        );
        assert_eq!(
            canonical_program_key("  Chrome.exe ").as_deref(),
            Some("chrome")
        );
    }

    #[test]
    fn rejects_empty_path_control_and_oversized_keys() {
        for value in ["", "   ", "C:\\", "\0game.exe", &"x".repeat(129)] {
            assert_eq!(canonical_program_key(value), None);
        }
        assert!(validate_key("chrome").is_ok());
        assert!(validate_key("Chrome.EXE").is_err());
    }
}
