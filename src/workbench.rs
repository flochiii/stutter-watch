//! Background state machine used by both desktop renderers.
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};
pub const SOURCE_KEYS: [&str; 14] = [
    "cpu_total",
    "cpu_cores",
    "memory",
    "disks",
    "process_cpu",
    "process_memory",
    "process_io",
    "window_response",
    "frames",
    "gpu",
    "gpu_details",
    "dpc",
    "dpc_events",
    "boot",
];

pub struct Workbench {
    pub query: String,
    pub captures: Vec<Value>,
    pub total_captures: usize,
    pub next_offset: Option<usize>,
    pub indexing_count: usize,
    pub selected: Option<String>,
    pub baseline: Option<String>,
    pub runs: Vec<String>,
    pub graph_metric: String,
    pub name: String,
    pub target: String,
    pub notes: String,
    pub hardware: String,
    pub os: String,
    pub driver: String,
    pub power_mode: String,
    pub process_id: String,
    pub stream_id: String,
    pub regions: Vec<Value>,
    pub scene: String,
    pub start: String,
    pub end: String,
    pub target_fps: String,
    pub profile: String,
    pub language: String,
    pub sources: Vec<String>,
    pub metadata: Value,
    pub report: String,
    pub result: Value,
    pub error: String,
    pending: Option<Receiver<(String, Result<Value, String>)>>,
}
impl Default for Workbench {
    fn default() -> Self {
        Self {
            query: String::new(),
            captures: Vec::new(),
            total_captures: 0,
            next_offset: None,
            indexing_count: 0,
            selected: None,
            baseline: None,
            runs: Vec::new(),
            graph_metric: "frames".into(),
            name: String::new(),
            target: String::new(),
            notes: String::new(),
            hardware: String::new(),
            os: String::new(),
            driver: String::new(),
            power_mode: String::new(),
            process_id: String::new(),
            stream_id: String::new(),
            regions: Vec::new(),
            scene: String::new(),
            start: String::new(),
            end: String::new(),
            target_fps: "60".into(),
            profile: "Default".into(),
            language: "en".into(),
            sources: Vec::new(),
            metadata: json!({}),
            report: String::new(),
            result: Value::Null,
            error: String::new(),
            pending: None,
        }
    }
}
impl Workbench {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn start(&mut self, root: PathBuf, operation: &str, payload: Value) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error.clear();
        let operation = operation.to_owned();
        let mut body = payload;
        if let Some(obj) = body.as_object_mut() {
            obj.entry("language")
                .or_insert_with(|| json!(self.language));
        }
        std::thread::spawn(move || {
            let request_operation = if operation == "list_more" {
                "list"
            } else {
                &operation
            };
            let result = crate::workflow::command(&root, request_operation, &body.to_string())
                .map_err(|e| e.to_string());
            let _ = tx.send((operation, result));
        });
    }
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        let message = match rx.try_recv() {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.error = "Analysis worker stopped".into();
                return true;
            }
        };
        self.pending = None;
        match message {
            (_, Err(error)) => self.error = error,
            (operation, Ok(value)) => {
                if let Some(captures) = value["captures"].as_array() {
                    if operation == "list_more" {
                        for capture in captures {
                            if let Some(existing) = self
                                .captures
                                .iter_mut()
                                .find(|row| row["id"] == capture["id"])
                            {
                                *existing = capture.clone();
                            } else {
                                self.captures.push(capture.clone());
                            }
                        }
                    } else {
                        self.captures = captures.clone();
                    }
                    self.total_captures = value["total"]
                        .as_u64()
                        .and_then(|v| usize::try_from(v).ok())
                        .unwrap_or(self.captures.len());
                    self.next_offset = value["next_offset"]
                        .as_u64()
                        .and_then(|v| usize::try_from(v).ok());
                    self.indexing_count = value["indexing_count"]
                        .as_u64()
                        .and_then(|v| usize::try_from(v).ok())
                        .unwrap_or_default();
                }
                if operation == "delete" {
                    let deleted = value["id"].as_str();
                    if deleted == self.selected.as_deref() {
                        self.selected = None;
                        self.name.clear();
                        self.target.clear();
                        self.notes.clear();
                        self.scene.clear();
                        self.regions.clear();
                        self.report.clear();
                        self.result = Value::Null;
                    }
                    if deleted == self.baseline.as_deref() {
                        self.baseline = None;
                    }
                    if let Some(id) = deleted {
                        self.runs.retain(|r| r != id);
                    }
                    self.error.clear();
                }
                if operation == "load_metadata" {
                    self.metadata = value["metadata"].clone();
                    self.name = value["metadata"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .into();
                    self.target = value["metadata"]["target"]
                        .as_str()
                        .unwrap_or_default()
                        .into();
                    self.notes = value["metadata"]["notes"]
                        .as_str()
                        .unwrap_or_default()
                        .into();
                    self.hardware = value["metadata"]["hardware"]
                        .as_str()
                        .unwrap_or_default()
                        .into();
                    self.os = value["metadata"]["os"].as_str().unwrap_or_default().into();
                    self.driver = value["metadata"]["driver"]
                        .as_str()
                        .unwrap_or_default()
                        .into();
                    self.power_mode = value["metadata"]["power_mode"]
                        .as_str()
                        .unwrap_or_default()
                        .into();
                    self.regions = value["regions"].as_array().cloned().unwrap_or_default();
                    self.scene = value["metadata"]["scenes"]
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .into();
                }
                if operation == "load_profile" {
                    let p = &value["profile"];
                    self.target_fps = p["target_fps"].as_f64().unwrap_or(60.0).to_string();
                    self.sources = p["selected_sources"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    self.start = p["analysis_options"]["start_ms"]
                        .as_f64()
                        .map(|x| x.to_string())
                        .unwrap_or_default();
                    self.end = p["analysis_options"]["end_ms"]
                        .as_f64()
                        .map(|x| x.to_string())
                        .unwrap_or_default();
                    self.process_id = p["analysis_options"]["process_id"]
                        .as_u64()
                        .map(|x| x.to_string())
                        .unwrap_or_default();
                    self.stream_id = p["analysis_options"]["stream_id"]
                        .as_str()
                        .unwrap_or_default()
                        .into();
                }
                if let Some(markdown) = value["markdown"].as_str() {
                    self.report = markdown.into();
                    self.result = value;
                } else if let Some(filename) = value["filename"].as_str() {
                    self.error = format!("Saved: exports/{filename}");
                } else if value["saved"].as_bool() == Some(true) {
                    self.error = "Saved".into();
                    if operation == "save_metadata" {
                        self.metadata = value["metadata"].clone();
                        self.regions = value["regions"].as_array().cloned().unwrap_or_default();
                        if let Some(capture) = self
                            .captures
                            .iter_mut()
                            .find(|c| c["id"].as_str() == self.selected.as_deref())
                        {
                            capture["metadata"] = self.metadata.clone();
                            capture["regions"] = json!(self.regions);
                        }
                    }
                }
            }
        }
        true
    }
    pub fn options(&self) -> Result<Value, String> {
        let fps = self
            .target_fps
            .parse::<f64>()
            .map_err(|_| "Invalid target FPS")?;
        if !fps.is_finite() || !(1.0..=1000.0).contains(&fps) {
            return Err("Target FPS must be 1..1000".into());
        }
        let parse = |text: &str| -> Result<Option<f64>, String> {
            if text.trim().is_empty() {
                return Ok(None);
            }
            let value = text.parse::<f64>().map_err(|_| "Invalid time range")?;
            if !value.is_finite() || value < 0.0 {
                return Err("Invalid time range".into());
            }
            Ok(Some(value))
        };
        let start = parse(&self.start)?;
        let end = parse(&self.end)?;
        if start.zip(end).is_some_and(|(s, e)| s >= e) {
            return Err("Range end must be after start".into());
        }
        let process_id = if self.process_id.trim().is_empty() {
            None
        } else {
            Some(
                self.process_id
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "Invalid process ID")?,
            )
        };
        let stream = (!self.stream_id.trim().is_empty()).then_some(self.stream_id.trim());
        Ok(
            json!({"target_fps":fps,"start_ms":start,"end_ms":end,"selected_sources":self.sources,"process_id":process_id,"stream_id":stream}),
        )
    }
    pub fn select(&mut self, root: PathBuf, id: String) {
        if self.busy() {
            return;
        }
        if id.starts_with("pending:")
            || self.captures.iter().any(|row| {
                row["id"].as_str() == Some(&id) && row["indexing"].as_bool() == Some(true)
            })
        {
            self.error =
                "This capture is still being indexed. Refresh the library to retry.".into();
            return;
        }
        self.selected = Some(id.clone());
        self.report.clear();
        self.result = Value::Null;
        self.start(root, "load_metadata", json!({"id":id}));
    }
    pub fn action(&mut self, root: PathBuf, operation: &str) {
        if operation == "add_run" {
            if let Some(id) = &self.selected
                && !self.runs.contains(id)
                && self.runs.len() < 16
            {
                self.runs.push(id.clone());
            }
            self.error = format!("Runs: {}", self.runs.len());
            return;
        }
        let payload = match operation {
            "list" => json!({"query":self.query,"offset":0,"limit":200}),
            "list_more" => {
                let Some(offset) = self.next_offset else {
                    return;
                };
                json!({"query":self.query,"offset":offset,"limit":200})
            }
            "load_profile" => json!({"name":self.profile}),
            "save_profile" => match self.options() {
                Ok(options) => {
                    json!({"name":self.profile,"profile":{"name":self.profile,"selected_sources":self.sources,"target_fps":options["target_fps"],"analysis_options":options}})
                }
                Err(error) => {
                    self.error = error;
                    return;
                }
            },
            "save_metadata" => {
                let Some(id) = &self.selected else {
                    return;
                };
                let mut metadata = self.metadata.clone();
                if !metadata.is_object() {
                    metadata = json!({});
                }
                metadata["name"] = json!(self.name);
                metadata["target"] = json!(self.target);
                metadata["notes"] = json!(self.notes);
                metadata["hardware"] = json!(self.hardware);
                metadata["os"] = json!(self.os);
                metadata["driver"] = json!(self.driver);
                metadata["power_mode"] = json!(self.power_mode);
                metadata["scenes"] = json!(if self.scene.is_empty() {
                    Vec::<String>::new()
                } else {
                    vec![self.scene.clone()]
                });
                let mut payload = json!({"id":id,"metadata":metadata});
                if !self.scene.is_empty()
                    && let Ok(options) = self.options()
                    && let (Some(start), Some(end)) =
                        (options["start_ms"].as_f64(), options["end_ms"].as_f64())
                {
                    let mut regions = self.regions.clone();
                    regions.retain(|r| r["name"].as_str() != Some(self.scene.as_str()));
                    regions.push(json!({"name":self.scene,"start_ms":start,"end_ms":end}));
                    payload["regions"] = json!(regions);
                }
                payload
            }
            "analyze" | "compare" => {
                let Some(id) = &self.selected else {
                    return;
                };
                let options = match self.options() {
                    Ok(value) => value,
                    Err(error) => {
                        self.error = error;
                        return;
                    }
                };
                if operation == "compare" {
                    let Some(before) = &self.baseline else {
                        self.error = "Select a baseline first".into();
                        return;
                    };
                    json!({"before":before,"after":id,"options":options})
                } else {
                    json!({"id":id,"options":options})
                }
            }
            "summarize" => match self.options() {
                Ok(options) => json!({"ids":self.runs,"options":options}),
                Err(error) => {
                    self.error = error;
                    return;
                }
            },
            "export_json" | "export_md" | "export_png" => {
                let Some(id) = &self.selected else {
                    return;
                };
                let options = match self.options() {
                    Ok(value) => value,
                    Err(error) => {
                        self.error = error;
                        return;
                    }
                };
                let mut payload = json!({"id":id,"options":options,"format":operation.trim_start_matches("export_")});
                if self.result.get("before").is_some() {
                    payload["before"] = json!(self.baseline);
                }
                if self.result["result"]["runs"].as_u64().is_some() {
                    payload["ids"] = json!(self.runs);
                }
                self.start(root, "export", payload);
                return;
            }
            "delete" => {
                let Some(id) = &self.selected else {
                    return;
                };
                json!({"id":id,"query":self.query})
            }
            _ => return,
        };
        self.start(root, operation, payload);
    }
}
