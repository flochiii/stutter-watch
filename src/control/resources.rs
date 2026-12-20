//! Static MCP resources catalog and reader.
use crate::control::{audit, redact, registry};
use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Debug, Serialize)]
pub struct ResourceDef {
    pub uri: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    #[serde(rename = "mimeType")]
    pub mime_type: &'static str,
}

pub fn list() -> Vec<ResourceDef> {
    vec![
        ResourceDef {
            uri: "stutterwatch://status/current",
            name: "Current Status",
            description: "Latest recorder status summary.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "stutterwatch://status/incidents",
            name: "Recent Incidents",
            description: "Recent recorded stutter incidents.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "stutterwatch://config/effective",
            name: "Effective Config",
            description: "Current redacted configuration.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "stutterwatch://sources/capabilities",
            name: "Source Capabilities",
            description: "Platform telemetry source capabilities.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "stutterwatch://audit/recent",
            name: "Recent MCP Audit",
            description: "Latest hash-chained MCP audit entries.",
            mime_type: "application/json",
        },
        ResourceDef {
            uri: "stutterwatch://docs/mcp-guide",
            name: "MCP Agent Guide",
            description: "Summary of tool tiers, privacy defaults, and safe usage.",
            mime_type: "text/markdown",
        },
        ResourceDef {
            uri: "stutterwatch://tools/catalog",
            name: "Tool Catalog",
            description: "Static tool catalog and permission tiers.",
            mime_type: "application/json",
        },
    ]
}

pub fn read(
    uri: &str,
    logs_dir: &Path,
    config: &crate::config::Config,
) -> Result<(String, String)> {
    match uri {
        "stutterwatch://status/current" => {
            let value = crate::report::runtime_status(config)
                .unwrap_or_else(|e| json!({"error": e.to_string()}));
            Ok((
                "application/json".into(),
                serde_json::to_string_pretty(&value)?,
            ))
        }
        "stutterwatch://status/incidents" => {
            let status = crate::report::runtime_status(config).unwrap_or_else(|_| json!({}));
            let incidents = status
                .get("incidents")
                .cloned()
                .unwrap_or_else(|| json!([]));
            Ok((
                "application/json".into(),
                serde_json::to_string_pretty(&incidents)?,
            ))
        }
        "stutterwatch://config/effective" => {
            let mut value = serde_json::to_value(config)?;
            redact::redact_value(&mut value, true);
            Ok((
                "application/json".into(),
                serde_json::to_string_pretty(&value)?,
            ))
        }
        "stutterwatch://sources/capabilities" => {
            let value = json!({
                "platform": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "etw_frames": cfg!(windows),
                "dpc_isr": cfg!(windows),
                "nvml": cfg!(any(windows, target_os = "linux")),
                "psi_pressure": cfg!(target_os = "linux"),
                "smart_snapshot": cfg!(any(windows, target_os = "linux")),
            });
            Ok((
                "application/json".into(),
                serde_json::to_string_pretty(&value)?,
            ))
        }
        "stutterwatch://audit/recent" => {
            let entries = audit::read_recent(logs_dir, 50);
            Ok((
                "application/json".into(),
                serde_json::to_string_pretty(&entries)?,
            ))
        }
        "stutterwatch://docs/mcp-guide" => {
            let text = "# Stutter Watch MCP Guide\n\n- Disabled by default (`mcp.enabled = false`).\n- Never runs elevated for mutations.\n- Use library IDs from `captures.list`, never arbitrary paths.\n- Privacy redaction is enabled by default.\n";
            Ok(("text/markdown".into(), text.into()))
        }
        "stutterwatch://tools/catalog" => {
            let tools: Vec<Value> = registry::catalog()
                .into_iter()
                .map(|t| json!({"name": t.name, "tier": t.tier, "description": t.description}))
                .collect();
            Ok((
                "application/json".into(),
                serde_json::to_string_pretty(&tools)?,
            ))
        }
        _ => bail!("Unknown resource URI: {uri}"),
    }
}
