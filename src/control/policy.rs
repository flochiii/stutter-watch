//! Policy enforcement: MCP enabled check, elevation guard, scope tiers, path allowlists, rate limits.
use crate::config::McpConfig;
use crate::control::registry::Tier;
use anyhow::{Result, bail, ensure};
use std::{
    collections::VecDeque,
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

pub fn check_enabled(cfg: &McpConfig) -> Result<()> {
    ensure!(
        cfg.enabled,
        "MCP access is disabled. Enable it in Settings -> AI Access or set [mcp] enabled = true in config.toml."
    );
    Ok(())
}

pub fn check_scope(cfg: &McpConfig, tier: Tier) -> Result<()> {
    let allowed = match tier {
        Tier::T0 => cfg.scopes.read,
        Tier::T1 => cfg.scopes.additive,
        Tier::T2 => cfg.scopes.configure,
        Tier::T3 => cfg.scopes.destructive,
    };
    ensure!(
        allowed,
        "Tool tier {} is not permitted by current MCP scopes",
        tier.as_str()
    );
    Ok(())
}

/// Refuse mutating or destructive actions when the MCP adapter itself runs elevated.
pub fn check_elevation_guard(tier: Tier, is_elevated: bool) -> Result<()> {
    if is_elevated && matches!(tier, Tier::T1 | Tier::T2 | Tier::T3) {
        bail!(
            "Refusing {} tool call while MCP adapter is running elevated. Run `stutter-watch mcp` as a standard user.",
            tier.as_str()
        );
    }
    Ok(())
}

/// Validate a capture library ID (no traversal or path separators).
pub fn validate_capture_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && id.len() <= 256,
        "Invalid capture ID length"
    );
    ensure!(
        !id.contains("..") && !id.contains('/') && !id.contains('\\') && !id.contains('\0'),
        "Capture ID must not contain path separators or traversal sequences"
    );
    Ok(())
}

/// Validate that an import path is inside one of the user-configured allowlist directories.
pub fn validate_import_path(raw: &str, allowlist: &[PathBuf]) -> Result<PathBuf> {
    ensure!(
        !allowlist.is_empty(),
        "No import directories are allowlisted in mcp.import_allowlist"
    );
    let candidate = Path::new(raw);
    ensure!(candidate.is_absolute(), "Import path must be absolute");
    ensure!(
        !candidate
            .components()
            .any(|c| matches!(c, Component::ParentDir)),
        "Import path must not contain parent directory traversal"
    );
    let canonical = std::fs::canonicalize(candidate)?;
    ensure!(
        canonical.is_file(),
        "Import path must refer to a regular file"
    );
    for allowed_root in allowlist {
        if let Ok(root_canon) = std::fs::canonicalize(allowed_root)
            && canonical.starts_with(&root_canon)
        {
            return Ok(canonical);
        }
    }
    bail!("Import path is outside mcp.import_allowlist")
}

/// Require an explicit confirmation token for destructive T3 operations when dryRun is false.
pub fn require_confirm_token(args: &serde_json::Value, expected: &str) -> Result<()> {
    let provided = args.get("confirm").and_then(serde_json::Value::as_str);
    ensure!(
        provided == Some(expected),
        "Destructive operation requires confirm=\"{expected}\" when dryRun is false"
    );
    Ok(())
}

/// Sliding-window weighted rate limiter so agents cannot starve the recorder.
pub struct RateLimiter {
    window: Duration,
    max_weight: u32,
    events: Mutex<VecDeque<(Instant, u32)>>,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(Duration::from_secs(60), 300)
    }
}

impl RateLimiter {
    pub fn new(window: Duration, max_weight: u32) -> Self {
        Self {
            window,
            max_weight,
            events: Mutex::new(VecDeque::new()),
        }
    }

    pub fn allow(&self, weight: u32) -> bool {
        let now = Instant::now();
        let mut events = self.events.lock().unwrap_or_else(|e| e.into_inner());
        while let Some((ts, _)) = events.front() {
            if now.duration_since(*ts) > self.window {
                events.pop_front();
            } else {
                break;
            }
        }
        let used: u32 = events.iter().map(|(_, w)| *w).sum();
        if used.saturating_add(weight) > self.max_weight {
            return false;
        }
        events.push_back((now, weight));
        true
    }
}

/// Best-effort check for whether the current process is elevated.
pub fn current_process_is_elevated() -> bool {
    #[cfg(target_os = "linux")]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(windows)]
    {
        use windows::Win32::{
            Foundation::HANDLE,
            Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        };
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = windows::Win32::Foundation::CloseHandle(token);
            ok && elevation.TokenIsElevated != 0
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}
