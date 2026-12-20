//! Privacy redaction, markdown escaping, and output truncation for MCP responses.
use serde_json::Value;

pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 256 * 1024;
pub const MAX_ARGS_SUMMARY_BYTES: usize = 512;

/// Redact local home directories and window titles from a JSON value when privacy mode is active.
pub fn redact_value(value: &mut Value, redact_private: bool) {
    if !redact_private {
        return;
    }
    match value {
        Value::String(s) => {
            *s = redact_string(s);
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item, true);
            }
        }
        Value::Object(map) => {
            for (key, val) in map.iter_mut() {
                if matches!(
                    key.as_str(),
                    "title" | "window_title" | "window_titles" | "bearer_token"
                ) {
                    if key == "bearer_token" {
                        *val = Value::String("[REDACTED]".into());
                    } else if let Value::String(s) = val
                        && !s.is_empty()
                    {
                        *val = Value::String("[REDACTED]".into());
                    }
                } else {
                    redact_value(val, true);
                }
            }
        }
        _ => {}
    }
}

/// Redact user-specific absolute path prefixes in free-form strings.
pub fn redact_string(input: &str) -> String {
    let mut out = input.to_owned();
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .and_then(|v| v.into_string().ok())
        .filter(|h| !h.is_empty())
    {
        out = out.replace(&home, "<HOME>");
        let forward = home.replace('\\', "/");
        if forward != home {
            out = out.replace(&forward, "<HOME>");
        }
    }
    out
}

/// Escape control/markdown injection characters when embedding untrusted text in summaries.
pub fn escape_untrusted_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_control() && ch != '\n' && ch != '\t' {
            continue;
        }
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Truncate a UTF-8 string safely on a char boundary.
pub fn truncate_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    (input[..end].to_owned(), true)
}

/// Summarize tool arguments safely for the append-only audit log.
pub fn summarize_args(args: &Value) -> String {
    let mut copy = args.clone();
    redact_value(&mut copy, true);
    let raw = serde_json::to_string(&copy).unwrap_or_else(|_| "{}".into());
    let (short, truncated) = truncate_utf8(&raw, MAX_ARGS_SUMMARY_BYTES.saturating_sub(3));
    if truncated {
        format!("{short}...")
    } else {
        short
    }
}
