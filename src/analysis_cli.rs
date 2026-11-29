//! Offline commands; analysis never starts the recorder or another capture tool.
use crate::analysis::{self, AnalysisOptions};
use anyhow::{Result, ensure};
use clap::{Args, ValueEnum};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum OutputFormat {
    #[default]
    Json,
    Markdown,
    Png,
}
#[derive(Args, Debug)]
pub struct Selection {
    #[arg(long, default_value_t = 60.0)]
    pub target_fps: f64,
    #[arg(long)]
    pub start_ms: Option<f64>,
    #[arg(long)]
    pub end_ms: Option<f64>,
    #[arg(long)]
    pub process_id: Option<u32>,
    #[arg(long)]
    pub stream_id: Option<String>,
}
impl Selection {
    fn options(&self) -> Result<AnalysisOptions> {
        Ok(serde_json::from_value(
            json!({"target_fps":self.target_fps,"start_ms":self.start_ms,"end_ms":self.end_ms,"process_id":self.process_id,"stream_id":self.stream_id}),
        )?)
    }
}
#[derive(Args, Debug)]
pub struct AnalyzeArgs {
    pub file: PathBuf,
    #[command(flatten)]
    pub selection: Selection,
    #[arg(long, value_enum, default_value = "json")]
    pub format: OutputFormat,
    #[arg(long)]
    pub output: Option<PathBuf>,
}
#[derive(Args, Debug)]
pub struct CompareArgs {
    pub before: PathBuf,
    pub after: PathBuf,
    #[command(flatten)]
    pub selection: Selection,
    #[arg(long, value_enum, default_value = "json")]
    pub format: OutputFormat,
    #[arg(long)]
    pub output: Option<PathBuf>,
}
#[derive(Args, Debug)]
pub struct LibraryArgs {
    #[arg(long, default_value = "")]
    pub query: String,
    #[arg(long)]
    pub target: Option<String>,
    #[arg(long)]
    pub scene: Option<String>,
}

#[derive(Args, Debug)]
pub struct SummarizeArgs {
    #[arg(num_args=2..=16)]
    pub files: Vec<PathBuf>,
    #[command(flatten)]
    pub selection: Selection,
    #[arg(long, value_enum, default_value = "json")]
    pub format: OutputFormat,
    #[arg(long)]
    pub output: Option<PathBuf>,
}

pub fn summarize(args: &SummarizeArgs) -> Result<()> {
    let options = args.selection.options()?;
    let mut runs = Vec::new();
    for file in &args.files {
        let mut run = analysis::analyze(file, &options)?;
        crate::workflow::compact_run(&mut run);
        runs.push(run);
    }
    let result = analysis::summarize_runs(&runs);
    emit(
        &json!({"schema_version":1,"result":result}),
        &crate::workflow::run_markdown(&result),
        args.format,
        args.output.as_deref(),
    )
}

fn emit(
    value: &serde_json::Value,
    markdown: &str,
    format: OutputFormat,
    output: Option<&Path>,
) -> Result<()> {
    ensure!(
        !matches!(format, OutputFormat::Png) || output.is_some(),
        "PNG export requires --output FILE.png"
    );
    let bytes = match format {
        OutputFormat::Json => serde_json::to_vec_pretty(value)?,
        OutputFormat::Markdown => markdown.as_bytes().to_vec(),
        OutputFormat::Png => crate::analysis_card::render(markdown, value)?,
    };
    if let Some(path) = output {
        std::fs::write(path, bytes)?;
    } else {
        println!("{}", String::from_utf8(bytes)?);
    }
    Ok(())
}
pub fn analyze(args: &AnalyzeArgs) -> Result<()> {
    let result = analysis::analyze(&args.file, &args.selection.options()?)?;
    emit(
        &json!({"schema_version":1,"result":result.privacy_safe()}),
        &result.markdown(),
        args.format,
        args.output.as_deref(),
    )
}
pub fn compare(args: &CompareArgs) -> Result<()> {
    let options = args.selection.options()?;
    let before = analysis::analyze(&args.before, &options)?;
    let after = analysis::analyze(&args.after, &options)?;
    let result = analysis::compare(&before, &after);
    emit(
        &json!({"schema_version":1,"result":result.privacy_safe(),"before":before.privacy_safe(),"after":after.privacy_safe()}),
        &result.markdown(),
        args.format,
        args.output.as_deref(),
    )
}
pub fn library(root: &Path, args: &LibraryArgs) -> Result<()> {
    let result = crate::workflow::command(
        root,
        "list",
        &json!({"query":args.query,"target":args.target,"scene":args.scene}).to_string(),
    )?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
