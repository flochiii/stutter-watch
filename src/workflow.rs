//! Local, identifier-based analysis operations shared by native interfaces.
use crate::{
    analysis::{self, AnalysisOptions},
    session_library::{
        CaptureMetadata, CaptureProfile, LibraryFilter, NamedRegion, SessionLibrary,
    },
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::Path;

#[path = "export_retention.rs"]
mod export_retention;
pub use export_retention::{
    ExportCleanupReport, ExportLease, lease_export, maintain_exports, preserve_destination,
};

/// All capture references are library IDs; callers choose one private recording root.
pub fn command(root: &Path, operation: &str, payload: &str) -> Result<Value> {
    ensure!(payload.len() <= 1024 * 1024, "Request exceeds limit");
    let request: Value = serde_json::from_str(payload)?;
    if operation == "cleanup_exports" {
        return Ok(serde_json::to_value(maintain_exports(root)?)?);
    }
    let library = SessionLibrary::new(root)?;
    let id =
        |key: &str| -> Result<&str> { request[key].as_str().context("Capture ID is required") };
    let options = || -> Result<AnalysisOptions> {
        Ok(serde_json::from_value(
            request.get("options").cloned().unwrap_or_else(|| json!({})),
        )?)
    };
    match operation {
        "list" => {
            let filter = LibraryFilter {
                query: request["query"].as_str().unwrap_or_default().into(),
                target: request["target"].as_str().map(str::to_owned),
                scene: request["scene"].as_str().map(str::to_owned),
            };
            let offset = request
                .get("offset")
                .map(|v| v.as_u64().context("Invalid page offset"))
                .transpose()?
                .unwrap_or(0);
            let limit = request
                .get("limit")
                .map(|v| v.as_u64().context("Invalid page size"))
                .transpose()?
                .unwrap_or(200);
            let page =
                library.list_page(&filter, usize::try_from(offset)?, usize::try_from(limit)?)?;
            Ok(
                json!({"schema_version":1,"captures":page.captures,"profiles":library.profiles()?,
                "total":page.total,"next_offset":page.next_offset,"indexing_count":page.indexing_count,"offset":offset}),
            )
        }
        "analyze" => {
            let capture_id = id("id")?;
            let lang = request["language"].as_str().unwrap_or("en");
            let mut selected = options()?;
            selected.metadata = Some(library.load_metadata(capture_id)?);
            let result = analysis::analyze_many(&library.resolve_group(capture_id)?, &selected)?;
            let result_json = serde_json::to_value(&result)?;
            let verdict = analysis::build_verdict_from_json_localized(&result_json, lang);
            Ok(
                json!({"schema_version":1,"result":result,"verdict":verdict,"markdown":analysis::render_localized_markdown(&result, lang)}),
            )
        }
        "compare" => {
            let before_id = id("before")?;
            let after_id = id("after")?;
            let lang = request["language"].as_str().unwrap_or("en");
            let mut before_options = options()?;
            before_options.metadata = Some(library.load_metadata(before_id)?);
            let mut after_options = options()?;
            after_options.metadata = Some(library.load_metadata(after_id)?);
            let before =
                analysis::analyze_many(&library.resolve_group(before_id)?, &before_options)?;
            let after = analysis::analyze_many(&library.resolve_group(after_id)?, &after_options)?;
            let result = analysis::compare(&before, &after);
            Ok(
                json!({"schema_version":1,"result":result,"markdown":analysis::render_localized_comparison_markdown(&result, lang),"before":before,"after":after}),
            )
        }
        "summarize" => {
            let ids = request["ids"]
                .as_array()
                .context("Select captures for the run group")?;
            ensure!((2..=16).contains(&ids.len()), "Select 2 to 16 runs");
            ensure!(
                ids.iter()
                    .filter_map(Value::as_str)
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    == ids.len(),
                "Each independent run must be selected once"
            );
            let mut runs = Vec::new();
            for id in ids {
                let id = id.as_str().context("Invalid capture ID")?;
                let mut selected = options()?;
                selected.metadata = Some(library.load_metadata(id)?);
                let mut result = analysis::analyze_many(&library.resolve_group(id)?, &selected)?;
                compact_run(&mut result);
                runs.push(result);
            }
            let lang = request["language"].as_str().unwrap_or("en");
            let result = analysis::summarize_runs(&runs);
            Ok(
                json!({"schema_version":1,"markdown":run_markdown_localized(&result, lang),"result":result}),
            )
        }
        "load_metadata" => Ok(
            json!({"metadata":library.load_metadata(id("id")?)?,"regions":library.load_regions(id("id")?)?}),
        ),
        "save_metadata" => {
            let metadata: CaptureMetadata = serde_json::from_value(request["metadata"].clone())?;
            library.save_metadata(id("id")?, &metadata)?;
            if let Some(regions) = request.get("regions") {
                library.save_regions(
                    id("id")?,
                    &serde_json::from_value::<Vec<NamedRegion>>(regions.clone())?,
                )?;
            }
            Ok(json!({"saved":true,"metadata":metadata,"regions":library.load_regions(id("id")?)?}))
        }
        "save_regions" => {
            let regions: Vec<NamedRegion> = serde_json::from_value(request["regions"].clone())?;
            library.save_regions(id("id")?, &regions)?;
            Ok(json!({"saved":true,"regions":regions}))
        }
        "delete" => {
            let capture_id = id("id")?;
            library.delete(capture_id)?;
            let filter = LibraryFilter {
                query: request["query"].as_str().unwrap_or_default().into(),
                target: request["target"].as_str().map(str::to_owned),
                scene: request["scene"].as_str().map(str::to_owned),
            };
            let page = library.list_page(&filter, 0, 200)?;
            Ok(
                json!({"deleted":true,"id":capture_id,"captures":page.captures,
                "total":page.total,"next_offset":page.next_offset,"indexing_count":page.indexing_count,"offset":0}),
            )
        }
        "profiles" => Ok(json!({"profiles":library.profiles()?})),
        "save_profile" => {
            let profile: CaptureProfile = serde_json::from_value(request["profile"].clone())?;
            library.save_profile(id("name")?, &profile)?;
            Ok(json!({"saved":true,"profile":profile}))
        }
        "load_profile" => Ok(json!({"profile":library.load_profile(id("name")?)?})),
        "import" => {
            let source = Path::new(id("path")?);
            let reserve = request["reserve_bytes"]
                .as_u64()
                .unwrap_or(256 * 1024 * 1024);
            let destination = crate::capture_import::import(source, root, reserve)?;
            // Rebuild the bounded index so the new capture is immediately selectable.
            let imported_id = crate::session_library::capture_id(&destination)?;
            let imported = library.entry(&imported_id)?;
            let page = library.list_page(&LibraryFilter::default(), 0, 200)?;
            Ok(json!({"imported":imported,"captures":page.captures,
                "total":page.total,"next_offset":page.next_offset,"indexing_count":page.indexing_count,"offset":0}))
        }
        "export" => {
            let format = id("format")?;
            ensure!(
                ["json", "md", "png"].contains(&format),
                "Unsupported export format"
            );
            let lang = request["language"].as_str().unwrap_or("en");
            let (operation, selection) = if request.get("ids").and_then(Value::as_array).is_some() {
                (
                    "summarize",
                    json!({"ids":request["ids"],"options":options()?,"language":lang}),
                )
            } else if request.get("before").and_then(Value::as_str).is_some() {
                (
                    "compare",
                    json!({"before":id("before")?,"after":id("id")?,"options":options()?,"language":lang}),
                )
            } else {
                (
                    "analyze",
                    json!({"id":id("id")?,"options":options()?,"language":lang}),
                )
            };
            let mut result = command(root, operation, &selection.to_string())?;
            if operation == "analyze" {
                let safe =
                    serde_json::from_value::<analysis::AnalysisResult>(result["result"].clone())?
                        .privacy_safe();
                result["result"] = serde_json::to_value(safe)?;
            } else if operation == "compare" {
                for key in ["before", "after"] {
                    let safe =
                        serde_json::from_value::<analysis::AnalysisResult>(result[key].clone())?
                            .privacy_safe();
                    result[key] = serde_json::to_value(safe)?;
                }
                let safe =
                    serde_json::from_value::<analysis::ComparisonResult>(result["result"].clone())?
                        .privacy_safe();
                result["result"] = serde_json::to_value(safe)?;
            }
            let markdown = result["markdown"].as_str().context("Report unavailable")?;
            let bytes = match format {
                "json" => serde_json::to_vec_pretty(&result)?,
                "md" => markdown.as_bytes().to_vec(),
                _ => crate::analysis_card::render_for_language(markdown, &result, lang)?,
            };
            let saved = export_retention::save(root, format, &bytes)?;
            Ok(json!({"exported":true,"filename":saved.filename,
                "retention":{"max_bytes":100_000_000,"max_age_days":7,"removed_copies":saved.removed_copies}}))
        }
        _ => bail!("Unknown analysis operation"),
    }
}

/// Retain just the extrema needed for independent per-run statistics.
pub fn compact_run(result: &mut analysis::AnalysisResult) {
    result.timeline = ["cpu_pct", "ram_used_pct", "gpu_pct", "collection_ms"]
        .iter()
        .filter_map(|key| {
            result
                .timeline
                .iter()
                .filter(|p| p.metrics.contains_key(*key))
                .max_by(|a, b| a.metrics[*key].total_cmp(&b.metrics[*key]))
                .cloned()
        })
        .collect();
    for series in &mut result.series {
        series.points.clear();
    }
    result.findings.clear();
}
pub fn run_markdown(result: &analysis::RunSummary) -> String {
    run_markdown_localized(result, "en")
}

pub fn run_markdown_localized(result: &analysis::RunSummary, language: &str) -> String {
    use std::fmt::Write;
    let loc = crate::i18n::Text::new(language);
    let heading = loc.get("run_summary_heading");
    let intro = loc.format("run_summary_intro", &[("count", result.runs.to_string())]);
    let mut report = format!(
        "# {heading}\n\n{intro}\n\n| Metric | Min | Median | Max | Runs |\n| --- | ---: | ---: | ---: | ---: |\n"
    );
    for (name, metric) in &result.metrics {
        let _ = writeln!(
            report,
            "| {name} | {:.3} | {:.3} | {:.3} | {} |",
            metric.min, metric.median, metric.max, metric.runs
        );
    }
    for warning in &result.warnings {
        let _ = writeln!(report, "\n- {warning}");
    }
    let _ = writeln!(report, "\n---\n{}", loc.get("export_footer"));
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_operations_reject_paths_as_capture_ids() {
        let root = tempfile::tempdir().unwrap();
        for id in ["../secret", "C:\\private\\capture", "", "/etc/passwd"] {
            let request = json!({"id":id}).to_string();
            assert!(command(root.path(), "analyze", &request).is_err());
        }
        assert!(command(root.path(), "unsupported", "{}").is_err());
    }
    #[test]
    fn library_analysis_group_and_exports_round_trip_without_private_annotations() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("recordings");
        let mut ids = Vec::new();
        for (index, duration) in [16, 25].into_iter().enumerate() {
            let csv = temporary.path().join(format!("input-{index}.csv"));
            std::fs::write(&csv,format!("ProcessID,TimeInSeconds,MsBetweenPresents,MsInPresentAPI\n42,0.025,{duration},2\n42,0.050,{duration},2\n")).unwrap();
            command(
                &root,
                "import",
                &json!({"path":csv,"reserve_bytes":0}).to_string(),
            )
            .unwrap();
        }
        let captures = command(&root, "list", "{}").unwrap();
        for capture in captures["captures"].as_array().unwrap() {
            ids.push(capture["id"].as_str().unwrap().to_owned());
        }
        assert_eq!(ids.len(), 2);
        let request = json!({"id":ids[0],"metadata":{"name":"PRIVATE_TITLE","notes":"C:\\Users\\PRIVATE_OWNER\\notes","target":"C:\\PRIVATE_APP.exe"},"regions":[{"name":"Loading","start_ms":0.0,"end_ms":50.0}]});
        command(&root, "save_metadata", &request.to_string()).unwrap();
        let analyzed = command(&root, "analyze", &json!({"id":ids[0]}).to_string()).unwrap();
        assert_eq!(analyzed["result"]["frame_count"], 2);
        assert!(!analyzed["markdown"].as_str().unwrap().contains("PRIVATE"));
        let group = command(&root, "summarize", &json!({"ids":ids}).to_string()).unwrap();
        assert_eq!(group["result"]["runs"], 2);
        assert!(
            command(
                &root,
                "summarize",
                &json!({"ids":[ids[0],ids[0]]}).to_string()
            )
            .is_err()
        );
        for format in ["json", "md", "png"] {
            let saved = command(
                &root,
                "export",
                &json!({"id":ids[0],"format":format}).to_string(),
            )
            .unwrap();
            let bytes = std::fs::read(
                root.join("exports")
                    .join(saved["filename"].as_str().unwrap()),
            )
            .unwrap();
            if format == "png" {
                assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
            } else {
                assert!(!String::from_utf8(bytes).unwrap().contains("PRIVATE"));
            }
        }
        let saved = command(
            &root,
            "export",
            &json!({"ids":ids,"format":"json"}).to_string(),
        )
        .unwrap();
        assert!(
            root.join("exports")
                .join(saved["filename"].as_str().unwrap())
                .is_file()
        );
        let after_delete = command(&root, "delete", &json!({"id":ids[0]}).to_string()).unwrap();
        assert_eq!(after_delete["deleted"], true);
        assert_eq!(after_delete["captures"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn android_export_lease_rpc_defers_cleanup_until_copy_is_released() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("recordings");
        let csv = temporary.path().join("lease-input.csv");
        std::fs::write(
            &csv,
            "ProcessID,TimeInSeconds,MsBetweenPresents,MsInPresentAPI\n42,0.025,16,2\n42,0.050,25,2\n",
        )
        .unwrap();
        command(
            &root,
            "import",
            &json!({"path":csv,"reserve_bytes":0}).to_string(),
        )
        .unwrap();
        let captures = command(&root, "list", "{}").unwrap();
        let id = captures["captures"][0]["id"].as_str().unwrap();
        let saved = command(
            &root,
            "export",
            &json!({"id":id,"format":"png"}).to_string(),
        )
        .unwrap();
        let filename = saved["filename"].as_str().unwrap();
        let path = root.join("exports").join(filename);
        let lease_request = |operation: &str, payload: Value| {
            crate::mobile::offline_command(
                &json!({"directory":root,"command":operation,"payload":payload}).to_string(),
            )
        };
        let leased: Value = serde_json::from_str(
            &lease_request("lease_export", json!({"filename":filename})).unwrap(),
        )
        .unwrap();

        let manifest_path = root.join("exports/.owned-exports.json");
        let mut manifest: Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        manifest["entries"][0]["created_ms"] = json!(0);
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

        let deferred = maintain_exports(&root).unwrap();
        assert_eq!(deferred.removed_copies, 0);
        assert_eq!(deferred.deferred_copies, 1);
        assert!(path.is_file());

        let released: Value = serde_json::from_str(
            &lease_request(
                "release_export_lease",
                json!({"lease_id":leased["lease_id"]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(released["released"], true);
        assert_eq!(maintain_exports(&root).unwrap().removed_copies, 1);
        assert!(!path.exists());
    }
}
