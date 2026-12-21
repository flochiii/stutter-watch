//! Shared control layer ("one brain") powering MCP stdio, local HTTP, and IPC adapters.
pub mod audit;
pub mod policy;
pub mod prompts;
pub mod redact;
pub mod registry;
pub mod resources;
#[cfg(test)]
mod tests;

use crate::{
    config::Config,
    control::{
        audit::AuditOutcome,
        policy::RateLimiter,
        registry::{Tier, ToolDef},
    },
    workflow,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Debug, Serialize)]
pub struct CallResult {
    pub schema_version: u32,
    pub tool: String,
    pub tier: Tier,
    pub dry_run: bool,
    pub redacted: bool,
    pub truncated: bool,
    pub data: Value,
}

pub trait LiveBridge: Send + Sync {
    fn request(&self, op: &str, args: &Value) -> Result<Value>;
}

pub struct NoLiveBridge;
impl LiveBridge for NoLiveBridge {
    fn request(&self, op: &str, _args: &Value) -> Result<Value> {
        bail!("Live recorder IPC is unavailable for operation `{op}`")
    }
}

pub struct ControlEngine {
    pub config_path: PathBuf,
    pub logs_dir: PathBuf,
    limiter: RateLimiter,
}

impl ControlEngine {
    pub fn new(config_path: PathBuf, logs_dir: PathBuf) -> Self {
        Self {
            config_path,
            logs_dir,
            limiter: RateLimiter::default(),
        }
    }

    pub fn call(
        &self,
        client: &str,
        tool_name: &str,
        args: &Value,
        config: &Config,
        bridge: &dyn LiveBridge,
    ) -> Result<CallResult> {
        self.call_with_elevation(
            client,
            tool_name,
            args,
            config,
            bridge,
            policy::current_process_is_elevated(),
        )
    }

    pub fn call_with_elevation(
        &self,
        client: &str,
        tool_name: &str,
        args: &Value,
        config: &Config,
        bridge: &dyn LiveBridge,
        is_elevated: bool,
    ) -> Result<CallResult> {
        let start = Instant::now();
        let def =
            registry::find(tool_name).with_context(|| format!("Unknown MCP tool: {tool_name}"))?;
        let args_summary = redact::summarize_args(args);

        let audit_record = |outcome: AuditOutcome, err: Option<String>| {
            if config.mcp.audit_log {
                let _ = audit::append(
                    &self.logs_dir,
                    client,
                    def.name,
                    def.tier,
                    outcome,
                    start.elapsed().as_millis() as u64,
                    args_summary.clone(),
                    err,
                );
            }
        };

        if let Err(e) = policy::check_enabled(&config.mcp) {
            audit_record(AuditOutcome::Disabled, Some(e.to_string()));
            return Err(e);
        }
        if let Err(e) = policy::check_scope(&config.mcp, def.tier) {
            audit_record(AuditOutcome::Denied, Some(e.to_string()));
            return Err(e);
        }
        if let Err(e) = policy::check_elevation_guard(def.tier, is_elevated) {
            audit_record(AuditOutcome::Denied, Some(e.to_string()));
            return Err(e);
        }
        if !self.limiter.allow(def.rate_weight) {
            let msg = format!("Rate limit exceeded for tool {}", def.name);
            audit_record(AuditOutcome::RateLimited, Some(msg.clone()));
            bail!("{msg}");
        }

        let dry_run = args
            .get("dryRun")
            .and_then(Value::as_bool)
            .unwrap_or(matches!(def.tier, Tier::T2 | Tier::T3));

        let result = self.dispatch(&def, args, config, bridge, dry_run);
        match result {
            Ok(mut data) => {
                if config.mcp.redact_private {
                    redact::redact_value(&mut data, true);
                }
                let serialized = serde_json::to_string(&data)?;
                let mut truncated = false;
                if serialized.len() > redact::DEFAULT_MAX_OUTPUT_BYTES {
                    let (clipped, was_clipped) =
                        redact::truncate_utf8(&serialized, redact::DEFAULT_MAX_OUTPUT_BYTES);
                    truncated = was_clipped;
                    data = json!({"truncated": true, "preview": clipped});
                }
                let outcome = if dry_run && matches!(def.tier, Tier::T2 | Tier::T3) {
                    AuditOutcome::DryRun
                } else {
                    AuditOutcome::Allowed
                };
                audit_record(outcome, None);
                Ok(CallResult {
                    schema_version: 1,
                    tool: def.name.to_owned(),
                    tier: def.tier,
                    dry_run,
                    redacted: config.mcp.redact_private,
                    truncated,
                    data,
                })
            }
            Err(e) => {
                audit_record(AuditOutcome::Error, Some(e.to_string()));
                Err(e)
            }
        }
    }

    fn dispatch(
        &self,
        def: &ToolDef,
        args: &Value,
        config: &Config,
        bridge: &dyn LiveBridge,
        dry_run: bool,
    ) -> Result<Value> {
        let root = &self.logs_dir;
        match def.name {
            "status.get" => Ok(crate::report::runtime_status(config)?),
            "status.series" => {
                let minutes = args
                    .get("minutes")
                    .and_then(Value::as_u64)
                    .unwrap_or(10)
                    .clamp(1, 60);
                crate::report::recent_series(config, minutes)
            }
            "status.incidents" => {
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 100) as usize;
                let incidents = crate::report::recent_incidents(config, limit)?;
                Ok(json!({"incidents": incidents, "count": incidents.len()}))
            }
            "status.report" => {
                let hours = args
                    .get("hours")
                    .and_then(Value::as_u64)
                    .unwrap_or(24)
                    .clamp(1, 720);
                let language = args
                    .get("language")
                    .and_then(Value::as_str)
                    .unwrap_or(&config.language);
                crate::report::report_summary_json(config, hours, language)
            }
            "sources.health" => {
                let report = crate::doctor::inspect(&self.config_path)?;
                Ok(serde_json::to_value(report)?)
            }
            "sources.capabilities" => Ok(json!({
                "platform": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "etw_frames": cfg!(windows),
                "dpc_isr": cfg!(windows),
                "nvml": cfg!(any(windows, target_os = "linux")),
                "psi_pressure": cfg!(target_os = "linux"),
                "smart_snapshot": cfg!(any(windows, target_os = "linux")),
                "shader_pso_hints": cfg!(windows),
                "frame_generation_tag": true,
            })),
            "captures.list" => workflow::command(root, "list", &serde_json::to_string(args)?),
            "captures.get" => {
                let id = require_id(args, "id")?;
                workflow::command(root, "load_metadata", &json!({"id": id}).to_string())
            }
            "captures.profiles.list" => {
                let page = workflow::command(root, "list", &json!({"limit": 1}).to_string())?;
                Ok(json!({"profiles": page.get("profiles").cloned().unwrap_or_else(|| json!([]))}))
            }
            "analysis.run" => {
                let id = require_id(args, "id")?;
                let mut req = args.clone();
                req["id"] = json!(id);
                let mut out = workflow::command(root, "analyze", &req.to_string())?;
                if let Some(res) = out.get_mut("result") {
                    let verdict = crate::analysis::build_verdict_from_json(res);
                    // Bound verbose timeline array before MCP size limiting so verdict/metrics stay intact.
                    if let Some(timeline) = res.get_mut("timeline").and_then(Value::as_array_mut)
                        && timeline.len() > 60
                    {
                        let total = timeline.len();
                        let step = (total as f64 / 60.0).ceil() as usize;
                        let sampled: Vec<Value> = timeline
                            .iter()
                            .step_by(step.max(1))
                            .take(60)
                            .cloned()
                            .collect();
                        *timeline = sampled;
                        res["timeline_truncated"] = json!(true);
                        res["timeline_original_len"] = json!(total);
                    }
                    out["verdict"] = serde_json::to_value(verdict)?;
                }
                Ok(out)
            }
            "analysis.compare" => {
                let _ = require_id(args, "before")?;
                let _ = require_id(args, "after")?;
                workflow::command(root, "compare", &args.to_string())
            }
            "analysis.summarize" => {
                let ids = args
                    .get("ids")
                    .and_then(Value::as_array)
                    .context("ids array is required")?;
                for id in ids {
                    policy::validate_capture_id(id.as_str().context("Each id must be a string")?)?;
                }
                workflow::command(root, "summarize", &args.to_string())
            }
            "config.get" => {
                let mut value = serde_json::to_value(config)?;
                redact::redact_value(&mut value, true);
                Ok(value)
            }
            "config.validate" => {
                let proposed = args.get("config").context("config object is required")?;
                let parsed: Config = serde_json::from_value(proposed.clone())?;
                parsed.validate()?;
                Ok(json!({"valid": true}))
            }
            "hud.get" => Ok(serde_json::to_value(&config.hud)?),
            "privacy.get" => Ok(json!({
                "window_titles": config.privacy.window_titles,
                "mcp_redact_private": config.mcp.redact_private,
            })),
            "diagnostics.doctor" => {
                let report = crate::doctor::inspect(&self.config_path)?;
                Ok(serde_json::to_value(report)?)
            }
            "diagnostics.tail_log" => {
                let lines = args
                    .get("lines")
                    .and_then(Value::as_u64)
                    .unwrap_or(50)
                    .clamp(1, 200) as usize;
                let tail = read_diag_tail(root, lines);
                Ok(json!({"lines": tail}))
            }
            "diagnostics.self_test" => {
                let (count, valid) = audit::verify_chain(root)?;
                Ok(json!({
                    "audit_entries": count,
                    "audit_chain_valid": valid,
                    "elevated": policy::current_process_is_elevated(),
                }))
            }
            "captures.mark" => bridge.request("mark", args),
            "captures.metadata.update" => {
                let _ = require_id(args, "id")?;
                workflow::command(root, "save_metadata", &args.to_string())
            }
            "captures.regions.set" => {
                let id = require_id(args, "id")?;
                let current =
                    workflow::command(root, "load_metadata", &json!({"id": id}).to_string())?;
                let payload = json!({
                    "id": id,
                    "metadata": current.get("metadata").cloned().unwrap_or_else(|| json!({})),
                    "regions": args.get("regions").cloned().unwrap_or_else(|| json!([])),
                });
                workflow::command(root, "save_metadata", &payload.to_string())
            }
            "captures.profile.apply" => {
                let id = require_id(args, "id")?;
                let profile = args
                    .get("profile")
                    .and_then(Value::as_str)
                    .context("profile is required")?;
                workflow::command(
                    root,
                    "apply_profile",
                    &json!({"id": id, "profile": profile}).to_string(),
                )
            }
            "captures.import_csv" | "captures.import_mangohud" => {
                let raw = args
                    .get("path")
                    .and_then(Value::as_str)
                    .context("path is required")?;
                let safe_path = policy::validate_import_path(raw, &config.mcp.import_allowlist)?;
                let imported = crate::capture_import::import(
                    &safe_path,
                    root,
                    config.history.reserve_free_bytes,
                )?;
                Ok(
                    json!({"imported_path": imported.file_name().and_then(|n| n.to_str()).unwrap_or("")}),
                )
            }
            "analysis.export" | "export.report_md" | "export.card_png" | "export.bundle_json" => {
                let id = require_id(args, "id")?;
                let format = match def.name {
                    "export.report_md" => "md",
                    "export.card_png" => "png",
                    "export.bundle_json" => "json",
                    _ => args.get("format").and_then(Value::as_str).unwrap_or("md"),
                };
                let lang = args.get("language").and_then(Value::as_str).unwrap_or("en");
                let template = args
                    .get("template")
                    .and_then(Value::as_str)
                    .unwrap_or("personal");
                let analysis = workflow::command(
                    root,
                    "analyze",
                    &json!({"id": id, "language": lang}).to_string(),
                )?;
                let exports_dir = root.join("exports");
                std::fs::create_dir_all(&exports_dir)?;
                let ext = match format {
                    "json" | "md" | "html" | "png" => format,
                    other => bail!("Unsupported export format: {other}"),
                };
                let safe_id: String = id
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .take(64)
                    .collect();
                let out_path = exports_dir.join(format!("mcp_{safe_id}_{template}.{ext}"));
                let markdown = analysis
                    .get("markdown")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match ext {
                    "json" => std::fs::write(&out_path, serde_json::to_vec_pretty(&analysis)?)?,
                    "md" => {
                        let rendered = crate::report::render_template(template, markdown);
                        std::fs::write(&out_path, rendered)?;
                    }
                    "html" => {
                        let rendered = crate::report::render_html_report(id, markdown, &analysis);
                        std::fs::write(&out_path, rendered)?;
                    }
                    "png" => {
                        let bytes = crate::analysis_card::render(markdown, &analysis)?;
                        std::fs::write(&out_path, bytes)?;
                    }
                    _ => {}
                }
                Ok(
                    json!({"file": out_path.file_name().and_then(|n| n.to_str()).unwrap_or(""), "format": ext, "template": template}),
                )
            }
            "app.show_panel" => bridge.request("show_panel", args),
            "config.patch" => {
                let patch = args
                    .get("patch")
                    .and_then(Value::as_object)
                    .context("patch object is required")?;
                let mut current = serde_json::to_value(config)?;
                let obj = current
                    .as_object_mut()
                    .context("config serialization error")?;
                let mut changed_keys = Vec::new();
                for (k, v) in patch {
                    // Never allow an MCP call to elevate its own scopes or disable audit.
                    ensure!(k != "mcp", "MCP cannot modify its own [mcp] policy block");
                    obj.insert(k.clone(), v.clone());
                    changed_keys.push(k.clone());
                }
                let updated: Config = serde_json::from_value(current)?;
                updated.validate()?;
                if !dry_run {
                    let toml_text = toml::to_string_pretty(&updated)?;
                    std::fs::write(&self.config_path, toml_text)?;
                }
                Ok(json!({"applied": !dry_run, "dry_run": dry_run, "changed_keys": changed_keys}))
            }
            "privacy.set" => {
                let window_titles = args
                    .get("window_titles")
                    .and_then(Value::as_bool)
                    .context("window_titles boolean is required")?;
                let mut updated = config.clone();
                updated.privacy.window_titles = window_titles;
                updated.validate()?;
                if !dry_run {
                    std::fs::write(&self.config_path, toml::to_string_pretty(&updated)?)?;
                }
                Ok(json!({"applied": !dry_run, "dry_run": dry_run, "window_titles": window_titles}))
            }
            "hud.set" => {
                let patch = args
                    .get("patch")
                    .and_then(Value::as_object)
                    .context("patch object is required")?;
                let mut hud_val = serde_json::to_value(&config.hud)?;
                let obj = hud_val.as_object_mut().context("hud serialization error")?;
                let mut changed = Vec::new();
                for (k, v) in patch {
                    obj.insert(k.clone(), v.clone());
                    changed.push(k.clone());
                }
                let mut updated = config.clone();
                updated.hud = serde_json::from_value(hud_val)?;
                updated.validate()?;
                if !dry_run {
                    std::fs::write(&self.config_path, toml::to_string_pretty(&updated)?)?;
                }
                Ok(json!({"applied": !dry_run, "dry_run": dry_run, "changed_keys": changed}))
            }
            "hud.toggle" => {
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .context("enabled boolean is required")?;
                let mut updated = config.clone();
                updated.hud.enabled = enabled;
                if !dry_run {
                    std::fs::write(&self.config_path, toml::to_string_pretty(&updated)?)?;
                }
                Ok(json!({"applied": !dry_run, "dry_run": dry_run, "enabled": enabled}))
            }
            "maintenance.autostart_set" => {
                if dry_run {
                    return Ok(json!({"applied": false, "dry_run": true}));
                }
                bridge.request("autostart_set", args)
            }
            "captures.delete" => {
                let id = require_id(args, "id")?;
                if dry_run {
                    return Ok(json!({"deleted": false, "dry_run": true, "id": id}));
                }
                policy::require_confirm_token(args, "DELETE")?;
                workflow::command(root, "delete", &json!({"id": id}).to_string())
            }
            "maintenance.prune" => {
                if dry_run {
                    return Ok(json!({"pruned": false, "dry_run": true}));
                }
                policy::require_confirm_token(args, "PRUNE")?;
                workflow::command(root, "cleanup_exports", "{}")
            }
            "maintenance.compress_history" => {
                if dry_run {
                    return Ok(json!({"compressed": false, "dry_run": true}));
                }
                policy::require_confirm_token(args, "COMPRESS")?;
                Ok(
                    json!({"compressed": false, "reason": "Stop the recorder and run `stutter-watch compress-history`"}),
                )
            }
            "maintenance.shutdown" => {
                if dry_run {
                    return Ok(json!({"shutdown": false, "dry_run": true}));
                }
                policy::require_confirm_token(args, "SHUTDOWN")?;
                bridge.request("shutdown", args)
            }
            other => bail!("Tool not implemented: {other}"),
        }
    }
}

fn require_id<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let id = args
        .get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("Missing required string argument `{key}`"))?;
    policy::validate_capture_id(id)?;
    Ok(id)
}

fn read_diag_tail(logs_dir: &Path, lines: usize) -> Vec<String> {
    let candidate = logs_dir.join("diagnostics.log");
    let Ok(text) = std::fs::read_to_string(candidate) else {
        return Vec::new();
    };
    let all: Vec<String> = text.lines().map(redact::redact_string).collect();
    let start = all.len().saturating_sub(lines);
    all[start..].to_vec()
}
