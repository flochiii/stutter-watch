//! Versioned results for finite commands. Interactive modes keep their own UI.
use serde::Serialize;
use serde_json::Value;

pub const SUCCESS: u8 = 0;
pub const OPERATIONAL_ERROR: u8 = 1;
pub const ARGUMENT_ERROR: u8 = 2;
pub const DAMAGED_CAPTURE: u8 = 3;
pub const DEGRADED: u8 = 4;

#[derive(Debug, Serialize)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct CommandResult {
    pub schema_version: u32,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorDetail>,
}

impl CommandResult {
    pub fn success(result: Value) -> Self {
        Self {
            schema_version: 1,
            status: "ok",
            result: Some(result),
            error: None,
        }
    }

    pub fn degraded(result: Value) -> Self {
        Self {
            status: "degraded",
            ..Self::success(result)
        }
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            schema_version: 1,
            status: "error",
            result: None,
            error: Some(ErrorDetail {
                code: code.into(),
                message: message.into(),
            }),
        }
    }

    pub fn print(&self) -> anyhow::Result<()> {
        use std::io::Write;
        let mut output = std::io::stdout().lock();
        serde_json::to_writer(&mut output, self)?;
        writeln!(output)?;
        Ok(())
    }
}
