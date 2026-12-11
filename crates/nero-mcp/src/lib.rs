use base64::Engine;
use nero_ax::SnapshotMode;
use nero_fleet::{AgentAction, BrowserFleet, BulkTabInput};
use nero_net::Cookie;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Deserialize)]
pub struct McpRequest {
    pub jsonrpc: Option<String>,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub struct McpResponse {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

/// Runs the native Model Context Protocol (MCP) server over stdio for Claude, Cursor,
/// Antigravity, Codex, and custom AI agent harnesses.
pub async fn run_stdio_mcp(fleet: Arc<BrowserFleet>) -> std::io::Result<()> {
    let stdin = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    let mut lines = stdin.lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: McpRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("invalid json: {e}") }
                });
                stdout.write_all(err.to_string().as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
                continue;
            }
        };

        if let Some(resp) = handle_mcp_request(&fleet, req).await {
            let serialized = serde_json::to_string(&resp).unwrap_or_default();
            stdout.write_all(serialized.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

/// Handles a single MCP JSON-RPC 2.0 request (used by both stdio and HTTP `/mcp`).
pub async fn handle_mcp_request(fleet: &Arc<BrowserFleet>, req: McpRequest) -> Option<McpResponse> {
    // Notifications (no id) do not return a response
    if req.id.is_none() && req.method.starts_with("notifications/") {
        return None;
    }

    let id = req.id.clone();
    let result = match req.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": {},
                "resources": {}
            },
            "serverInfo": {
                "name": "nero-browser",
                "version": "0.1.0"
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "resources/list" => Ok(json!({
            "resources": [
                {
                    "uri": "nero://memory",
                    "name": "Fleet Memory & Tier Report",
                    "mimeType": "application/json"
                },
                {
                    "uri": "nero://tabs",
                    "name": "Open Tabs Directory",
                    "mimeType": "application/json"
                }
            ]
        })),
        "resources/read" => {
            let uri = req.params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let content = match uri {
                "nero://memory" => serde_json::to_string_pretty(&fleet.memory_report()).unwrap_or_default(),
                "nero://tabs" => serde_json::to_string_pretty(&fleet.list_tabs()).unwrap_or_default(),
                _ => "{}".into(),
            };
            Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": content }]
            }))
        }
        "tools/call" => {
            let name = req.params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = req.params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call_tool(fleet, name, &args).await {
                Ok(text) => Ok(json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                })),
                Err(e) => Ok(json!({
                    "content": [{ "type": "text", "text": format!("Error: {e}") }],
                    "isError": true
                })),
            }
        }
        other => Err(json!({ "code": -32601, "message": format!("method not found: {other}") })),
    };

    Some(match result {
        Ok(res) => McpResponse {
            jsonrpc: "2.0".into(),
            id,
            result: Some(res),
            error: None,
        },
        Err(err) => McpResponse {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(err),
        },
    })
}

async fn call_tool(fleet: &Arc<BrowserFleet>, name: &str, args: &Value) -> nero_core::Result<String> {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str());

    match name {
        "browser_open" => {
            let info = if let Some(html) = s("html") {
                fleet.create_tab_with_html(
                    s("url").unwrap_or("about:blank"),
                    html,
                    s("context_id"),
                    false,
                )?
            } else {
                fleet.create_tab(s("url"), s("context_id")).await?
            };
            Ok(serde_json::to_string_pretty(&info).unwrap())
        }
        "browser_bulk_open" => {
            let specs: Vec<BulkTabInput> = args
                .get("tabs")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let tabs = fleet.bulk_create_tabs(specs).await?;
            let mem = fleet.memory_report();
            Ok(serde_json::to_string_pretty(&json!({
                "created": tabs.len(),
                "tabs": tabs.iter().take(25).collect::<Vec<_>>(),
                "memory": mem
            }))
            .unwrap())
        }
        "browser_navigate" => {
            let tab_id = s("tab_id").unwrap_or("");
            let url = s("url").unwrap_or("about:blank");
            let info = fleet.navigate(tab_id, url).await?;
            Ok(serde_json::to_string_pretty(&info).unwrap())
        }
        "browser_snapshot" => {
            let tab_id = s("tab_id").unwrap_or("");
            let mode = match s("mode").unwrap_or("compact") {
                "interactive" => SnapshotMode::Interactive,
                "full" => SnapshotMode::Full,
                "markdown" => SnapshotMode::Markdown,
                "axtree" => SnapshotMode::AxTree,
                _ => SnapshotMode::Compact,
            };
            let max_chars = args.get("max_chars").and_then(|v| v.as_u64()).unwrap_or(16_000) as usize;
            let snap = fleet.snapshot(tab_id, mode, max_chars)?;
            Ok(snap.text)
        }
        "browser_act" => {
            let tab_id = s("tab_id").unwrap_or("");
            let action: AgentAction = serde_json::from_value(args.clone())
                .map_err(|e| nero_core::NeroError::Serialization(e.to_string()))?;
            let res = fleet.act(tab_id, action).await?;
            Ok(serde_json::to_string_pretty(&res).unwrap())
        }
        "browser_eval" => {
            let tab_id = s("tab_id").unwrap_or("");
            let expression = s("expression").unwrap_or("");
            let res = fleet.eval_js(tab_id, expression)?;
            Ok(serde_json::to_string_pretty(&res).unwrap())
        }
        "browser_extract" => {
            let tab_id = s("tab_id").unwrap_or("");
            let ext = fleet.extract(tab_id)?;
            Ok(serde_json::to_string_pretty(&ext).unwrap())
        }
        "browser_screenshot" => {
            let tab_id = s("tab_id").unwrap_or("");
            let format = s("format").unwrap_or("svg");
            if format == "png" {
                let png = fleet.screenshot_png(tab_id)?;
                Ok(json!({
                    "format": "png",
                    "bytes": png.len(),
                    "base64": base64::engine::general_purpose::STANDARD.encode(png)
                })
                .to_string())
            } else {
                fleet.screenshot_svg(tab_id)
            }
        }
        "browser_tabs" => Ok(serde_json::to_string_pretty(&fleet.list_tabs()).unwrap()),
        "browser_close" => {
            if args.get("all").and_then(|v| v.as_bool()).unwrap_or(false) {
                let n = fleet.close_all_tabs();
                Ok(json!({ "closed": n }).to_string())
            } else {
                let tab_id = s("tab_id").unwrap_or("");
                fleet.close_tab(tab_id)?;
                Ok(json!({ "closed": tab_id }).to_string())
            }
        }
        "browser_memory_report" => Ok(serde_json::to_string_pretty(&fleet.memory_report()).unwrap()),
        "browser_freeze" => {
            if let Some(tid) = s("tab_id") {
                Ok(serde_json::to_string_pretty(&fleet.freeze_tab(tid)?).unwrap())
            } else {
                let keep = args.get("keep_active").and_then(|v| v.as_u64()).unwrap_or(16) as usize;
                let n = fleet.freeze_idle(keep);
                Ok(json!({ "frozen": n, "memory": fleet.memory_report() }).to_string())
            }
        }
        "browser_cookies" => {
            if let (Some(cname), Some(cval), Some(cdom)) = (s("name"), s("value"), s("domain")) {
                fleet.set_cookie(
                    s("tab_id"),
                    Cookie {
                        name: cname.into(),
                        value: cval.into(),
                        domain: cdom.into(),
                        path: s("path").unwrap_or("/").into(),
                        expires: None,
                        http_only: false,
                        secure: false,
                        same_site: "Lax".into(),
                    },
                )?;
            }
            let list = fleet.get_cookies(s("tab_id"), None)?;
            Ok(serde_json::to_string_pretty(&list).unwrap())
        }
        "browser_network_log" => {
            let tab_id = s("tab_id").unwrap_or("");
            Ok(serde_json::to_string_pretty(&fleet.network_log(tab_id)?).unwrap())
        }
        other => Err(nero_core::NeroError::Cdp {
            code: -32601,
            message: format!("unknown MCP tool: {other}"),
        }),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "browser_open",
            "description": "Open a new ultra-lightweight Nero Browser tab and navigate to a URL or load HTML.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string" },
                    "html": { "type": "string" },
                    "context_id": { "type": "string" }
                }
            }
        },
        {
            "name": "browser_bulk_open",
            "description": "Open dozens, hundreds, or thousands of tabs at once with automatic Hot/Warm/LZ4-Frozen memory tiering.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tabs": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["tabs"]
            }
        },
        {
            "name": "browser_navigate",
            "description": "Navigate an existing tab to a URL using Chromium-134 headers & cookies.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" }
                },
                "required": ["tab_id", "url"]
            }
        },
        {
            "name": "browser_snapshot",
            "description": "Return a token-efficient Chromium AXTree snapshot with deterministic @e1 interactive refs or Markdown.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "mode": { "type": "string", "enum": ["compact", "interactive", "full", "markdown", "axtree"] },
                    "max_chars": { "type": "integer" }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_act",
            "description": "Perform an interaction (click, type, select, press, scroll, focus) on a tab by @ref, CSS selector, or (x,y).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "action": { "type": "string", "enum": ["click", "type", "select", "press", "scroll", "focus"] },
                    "target": { "type": "string" },
                    "text": { "type": "string" },
                    "value": { "type": "string" },
                    "key": { "type": "string" }
                },
                "required": ["tab_id", "action"]
            }
        },
        {
            "name": "browser_eval",
            "description": "Execute JavaScript in a tab with live DOM & Chromium BOM bindings (0 idle JS heap).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "expression": { "type": "string" }
                },
                "required": ["tab_id", "expression"]
            }
        },
        {
            "name": "browser_extract",
            "description": "Extract structured page intelligence: Markdown, OpenGraph, Twitter Cards, JSON-LD, forms, tables, and links.",
            "inputSchema": {
                "type": "object",
                "properties": { "tab_id": { "type": "string" } },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_screenshot",
            "description": "Render a lightweight SVG or PNG wireframe screenshot with @ref overlays.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "format": { "type": "string", "enum": ["svg", "png"] }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_tabs",
            "description": "List all open tabs with their Hot/Warm/Frozen tier and exact memory footprint.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "browser_close",
            "description": "Close a single tab or all open tabs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "all": { "type": "boolean" }
                }
            }
        },
        {
            "name": "browser_memory_report",
            "description": "Inspect live process RSS, 1 GB RAM budget utilization, Hot/Warm/Frozen tab counts, and string interner savings.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "browser_freeze",
            "description": "Compress a specific tab or idle tabs via LZ4 down to ~3-12 KB each.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "keep_active": { "type": "integer" }
                }
            }
        },
        {
            "name": "browser_cookies",
            "description": "List or set RFC 6265 cookies for the browser context.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "name": { "type": "string" },
                    "value": { "type": "string" },
                    "domain": { "type": "string" }
                }
            }
        },
        {
            "name": "browser_network_log",
            "description": "Return captured HTTP requests, response statuses, headers, and timings for a tab.",
            "inputSchema": {
                "type": "object",
                "properties": { "tab_id": { "type": "string" } },
                "required": ["tab_id"]
            }
        }
    ])
}
