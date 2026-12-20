//! MCP (Model Context Protocol) adapter: stdio default, opt-in loopback HTTP, and client config helper.
use crate::{
    config::Config,
    control::{ControlEngine, LiveBridge, NoLiveBridge, audit, prompts, registry, resources},
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
};

pub const PROTOCOL_VERSION: &str = "2026-07-28";
const MAX_REQUEST_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum McpClient {
    Claude,
    Cursor,
    Vscode,
    Codex,
    Antigravity,
}

#[derive(Args, Debug)]
pub struct McpArgs {
    /// Serve MCP over standard input/output (default).
    #[arg(long)]
    pub stdio: bool,
    /// Serve MCP over loopback HTTP (requires mcp.allow_http = true and bearer token).
    #[arg(long, value_name = "ADDR")]
    pub http: Option<String>,
    #[command(subcommand)]
    pub command: Option<McpSubcommand>,
}

#[derive(Subcommand, Debug)]
pub enum McpSubcommand {
    /// Print ready-to-paste MCP client configuration.
    PrintConfig {
        #[arg(long, value_enum, default_value = "claude")]
        client: McpClient,
    },
    /// Inspect or verify the hash-chained MCP audit log.
    Audit {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        verify: bool,
    },
}

pub fn run(args: &McpArgs, config_path: &Path, bridge: &dyn LiveBridge) -> Result<()> {
    match &args.command {
        Some(McpSubcommand::PrintConfig { client }) => {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("stutter-watch"));
            println!("{}", format_client_config(*client, &exe, config_path));
            return Ok(());
        }
        Some(McpSubcommand::Audit { limit, verify }) => {
            let config = Config::read_existing(config_path)?;
            if *verify {
                let (count, valid) = audit::verify_chain(&config.logs_dir)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({"entries": count, "valid": valid}))?
                );
                if !valid {
                    bail!("MCP audit hash chain verification failed");
                }
            } else {
                let entries = audit::read_recent(&config.logs_dir, *limit);
                println!("{}", serde_json::to_string_pretty(&entries)?);
            }
            return Ok(());
        }
        None => {}
    }

    let config = Config::read_existing(config_path)?;
    let engine = ControlEngine::new(config_path.to_path_buf(), config.logs_dir.clone());

    if let Some(addr_str) = &args.http {
        serve_http(addr_str, &engine, &config, bridge)
    } else {
        serve_stdio(&engine, &config, bridge)
    }
}

pub fn format_client_config(client: McpClient, exe: &Path, config_path: &Path) -> String {
    let exe_str = exe.display().to_string();
    let cfg_str = config_path.display().to_string();
    let server = json!({
        "command": exe_str,
        "args": ["--config", cfg_str, "mcp", "--stdio"]
    });
    match client {
        McpClient::Vscode => {
            serde_json::to_string_pretty(&json!({ "servers": { "stutter-watch": server } }))
                .unwrap_or_default()
        }
        McpClient::Codex => {
            format!(
                "[mcp_servers.stutter_watch]\ncommand = \"{}\"\nargs = [\"--config\", \"{}\", \"mcp\", \"--stdio\"]\n",
                exe_str.replace('\\', "\\\\"),
                cfg_str.replace('\\', "\\\\")
            )
        }
        McpClient::Claude | McpClient::Cursor | McpClient::Antigravity => {
            serde_json::to_string_pretty(&json!({ "mcpServers": { "stutter-watch": server } }))
                .unwrap_or_default()
        }
    }
}

pub fn handle_jsonrpc(
    request: &Value,
    client_name: &str,
    engine: &ControlEngine,
    config: &Config,
    bridge: &dyn LiveBridge,
) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications (no id) never return a response frame.
    if id.is_none() && method.starts_with("notifications/") {
        return None;
    }

    let result: Result<Value> = match method {
        "initialize" | "server/discover" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "serverInfo": {
                "name": "stutter-watch",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "listChanged": false },
                "prompts": { "listChanged": false }
            },
            "mcpEnabled": config.mcp.enabled,
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools: Vec<Value> = registry::catalog()
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": t.input_schema,
                        "annotations": t.annotations,
                    })
                })
                .collect();
            Ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match engine.call(client_name, name, &args, config, bridge) {
                Ok(res) => Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&res).unwrap_or_default()
                    }],
                    "structuredContent": res,
                    "isError": false
                })),
                Err(e) => Ok(json!({
                    "content": [{ "type": "text", "text": e.to_string() }],
                    "isError": true
                })),
            }
        }
        "resources/list" => Ok(json!({ "resources": resources::list() })),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            resources::read(uri, &engine.logs_dir, config).map(|(mime, text)| {
                json!({ "contents": [{ "uri": uri, "mimeType": mime, "text": text }] })
            })
        }
        "prompts/list" => Ok(json!({ "prompts": prompts::list() })),
        "prompts/get" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let p_args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            prompts::get(name, &p_args)
        }
        _ => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id.unwrap_or(Value::Null),
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }));
        }
    };

    Some(match result {
        Ok(value) => json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": value
        }),
        Err(e) => json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "error": { "code": -32000, "message": e.to_string() }
        }),
    })
}

fn serve_stdio(engine: &ControlEngine, config: &Config, bridge: &dyn LiveBridge) -> Result<()> {
    ensure!(
        config.mcp.allow_stdio,
        "MCP stdio transport is disabled in config.toml ([mcp] allow_stdio = false)"
    );
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut out = stdout.lock();
    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > MAX_REQUEST_BYTES {
            let resp = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32600, "message": "Request exceeds 1 MiB limit" }
            });
            writeln!(out, "{resp}")?;
            out.flush()?;
            continue;
        }
        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                writeln!(out, "{resp}")?;
                out.flush()?;
                continue;
            }
        };
        if let Some(response) = handle_jsonrpc(&parsed, "stdio", engine, config, bridge) {
            writeln!(out, "{response}")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn serve_http(
    addr_str: &str,
    engine: &ControlEngine,
    config: &Config,
    bridge: &dyn LiveBridge,
) -> Result<()> {
    ensure!(
        config.mcp.enabled && config.mcp.allow_http,
        "MCP HTTP transport requires both [mcp] enabled = true and allow_http = true"
    );
    ensure!(
        config.mcp.bearer_token.len() >= 16,
        "MCP HTTP transport requires a bearer token of at least 16 characters"
    );
    let addr: SocketAddr = addr_str.parse().context("Invalid --http socket address")?;
    ensure!(
        is_loopback(addr.ip()),
        "MCP HTTP server may only bind to loopback (127.0.0.1 or ::1)"
    );
    let listener = TcpListener::bind(addr)?;
    for stream in listener.incoming().flatten() {
        let _ = handle_http_connection(stream, engine, config, bridge);
    }
    Ok(())
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.is_loopback()
}

fn handle_http_connection(
    mut stream: TcpStream,
    engine: &ControlEngine,
    config: &Config,
    bridge: &dyn LiveBridge,
) -> Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let mut buf = vec![0u8; MAX_REQUEST_BYTES + 16384];
    let n = stream.read(&mut buf)?;
    if n == 0 {
        return Ok(());
    }
    let raw = String::from_utf8_lossy(&buf[..n]);
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        return write_http(
            &mut stream,
            400,
            "Bad Request",
            &json!({"error": "Malformed HTTP"}),
        );
    };
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    if !request_line.starts_with("POST ") {
        return write_http(
            &mut stream,
            405,
            "Method Not Allowed",
            &json!({"error": "Use POST"}),
        );
    }
    let mut auth_ok = false;
    let mut origin_ok = true;
    for header in lines {
        let lower = header.to_ascii_lowercase();
        if let Some(val) = lower.strip_prefix("authorization:") {
            let expected = format!("bearer {}", config.mcp.bearer_token.to_ascii_lowercase());
            if val.trim() == expected {
                auth_ok = true;
            }
        } else if let Some(val) = lower.strip_prefix("origin:") {
            let trimmed = val.trim();
            if !trimmed.starts_with("http://127.0.0.1") && !trimmed.starts_with("http://localhost")
            {
                origin_ok = false;
            }
        }
    }
    if !origin_ok {
        return write_http(
            &mut stream,
            403,
            "Forbidden",
            &json!({"error": "Cross-origin rejected"}),
        );
    }
    if !auth_ok {
        return write_http(
            &mut stream,
            401,
            "Unauthorized",
            &json!({"error": "Invalid bearer token"}),
        );
    }
    let parsed: Value = match serde_json::from_str(body.trim()) {
        Ok(v) => v,
        Err(_) => {
            return write_http(
                &mut stream,
                400,
                "Bad Request",
                &json!({"error": "Invalid JSON"}),
            );
        }
    };
    let resp = handle_jsonrpc(&parsed, "http-loopback", engine, config, bridge)
        .unwrap_or_else(|| json!({"jsonrpc": "2.0", "id": null, "result": {}}));
    write_http(&mut stream, 200, "OK", &resp)
}

fn write_http(stream: &mut TcpStream, code: u16, reason: &str, body: &Value) -> Result<()> {
    let payload = serde_json::to_vec(body)?;
    let header = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()?;
    Ok(())
}

/// Convenience helper for CLI callers without a live recorder IPC handle.
pub fn run_offline(args: &McpArgs, config_path: &Path) -> Result<()> {
    run(args, config_path, &NoLiveBridge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_and_tools_list_return_valid_mcp_envelope() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let cfg = Config::default();
        let engine = ControlEngine::new(cfg_path, dir.path().to_path_buf());

        let init = handle_jsonrpc(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            "test",
            &engine,
            &cfg,
            &NoLiveBridge,
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(init["result"]["mcpEnabled"], false);

        let list = handle_jsonrpc(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            "test",
            &engine,
            &cfg,
            &NoLiveBridge,
        )
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.len() >= 35);
    }

    #[test]
    fn print_config_formats_all_supported_clients() {
        let exe = Path::new("stutter-watch");
        let cfg = Path::new("config.toml");
        for client in [
            McpClient::Claude,
            McpClient::Cursor,
            McpClient::Vscode,
            McpClient::Codex,
            McpClient::Antigravity,
        ] {
            let out = format_client_config(client, exe, cfg);
            assert!(out.contains("stutter-watch"));
            assert!(out.contains("--stdio"));
        }
    }

    #[test]
    fn loopback_guard_rejects_non_loopback_ips() {
        assert!(is_loopback("127.0.0.1".parse().unwrap()));
        assert!(is_loopback("::1".parse().unwrap()));
        assert!(!is_loopback("0.0.0.0".parse().unwrap()));
        assert!(!is_loopback("192.168.1.10".parse().unwrap()));
    }
}
