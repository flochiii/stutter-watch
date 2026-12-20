//! Static MCP prompts for common stutter investigation workflows.
use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Debug, Serialize)]
pub struct PromptDef {
    pub name: &'static str,
    pub description: &'static str,
}

pub fn list() -> Vec<PromptDef> {
    vec![
        PromptDef {
            name: "explain-stutter",
            description: "Investigate the latest incident and explain the most likely cause using cited metrics.",
        },
        PromptDef {
            name: "compare-before-after",
            description: "Compare two captures and state whether changes are statistically significant or within noise.",
        },
        PromptDef {
            name: "benchmark-triage",
            description: "Summarize 2–16 benchmark runs and highlight frame-time outliers.",
        },
        PromptDef {
            name: "privacy-safe-report",
            description: "Generate a privacy-safe report suitable for sharing publicly or with support.",
        },
        PromptDef {
            name: "configure-hud",
            description: "Inspect current HUD settings and propose a minimal dry-run config patch.",
        },
        PromptDef {
            name: "missing-frames-doctor",
            description: "Diagnose missing frame data, permissions, and telemetry source availability.",
        },
    ]
}

pub fn get(name: &str, args: &Value) -> Result<Value> {
    let text = match name {
        "explain-stutter" => {
            let id = args.get("id").and_then(Value::as_str).unwrap_or("<capture_id>");
            format!("Call `analysis.run` for capture `{id}`. Summarize the deterministic verdict, cite exact metric keys and timestamps, list contradictions, and treat `insufficient_data` honestly.")
        }
        "compare-before-after" => {
            let before = args.get("before").and_then(Value::as_str).unwrap_or("<before_id>");
            let after = args.get("after").and_then(Value::as_str).unwrap_or("<after_id>");
            format!("Call `analysis.compare` with before=`{before}` and after=`{after}`. Report median delta, bootstrap CI, MDE, and whether the difference is within noise.")
        }
        "benchmark-triage" => "Call `captures.list`, select 2–16 comparable runs, and run `analysis.summarize`. Report spread, 1% low stability, and any degraded captures.".to_owned(),
        "privacy-safe-report" => "Call `export.report_md` with template=`support` and confirm redaction is enabled before sharing the output.".to_owned(),
        "configure-hud" => "Call `hud.get` first, then propose a `hud.set` call with `dryRun: true` so the user can review the diff before applying.".to_owned(),
        "missing-frames-doctor" => "Call `diagnostics.doctor` and `sources.capabilities`. Explain which sources are unavailable due to permissions or platform limits.".to_owned(),
        _ => bail!("Unknown prompt: {name}"),
    };
    Ok(json!({
        "description": name,
        "messages": [{
            "role": "user",
            "content": { "type": "text", "text": text }
        }]
    }))
}
