use base64::Engine;
use nero_ax::SnapshotMode;
use nero_fleet::{AgentAction, BrowserFleet, BulkTabInput};
use nero_net::{Cookie, ResourceRule, RuleAction};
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
                "version": "0.2.0"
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
                Ok(content) => Ok(json!({
                    "content": content,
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

fn text_block(text: String) -> Vec<Value> {
    vec![json!({ "type": "text", "text": text })]
}

async fn call_tool(
    fleet: &Arc<BrowserFleet>,
    name: &str,
    args: &Value,
) -> nero_core::Result<Vec<Value>> {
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
            Ok(text_block(serde_json::to_string_pretty(&info).unwrap()))
        }
        "browser_bulk_open" => {
            let specs: Vec<BulkTabInput> = args
                .get("tabs")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let tabs = fleet.bulk_create_tabs(specs).await?;
            let mem = fleet.memory_report();
            Ok(text_block(
                serde_json::to_string_pretty(&json!({
                    "created": tabs.len(),
                    "tabs": tabs.iter().take(25).collect::<Vec<_>>(),
                    "memory": mem
                }))
                .unwrap(),
            ))
        }
        "browser_navigate" => {
            let tab_id = s("tab_id").unwrap_or("");
            let url = s("url").unwrap_or("about:blank");
            let info = fleet.navigate(tab_id, url).await?;
            let gate = fleet.check_gate(tab_id).ok();
            Ok(text_block(
                serde_json::to_string_pretty(&json!({ "tab": info, "gate": gate })).unwrap(),
            ))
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
            Ok(text_block(snap.text))
        }
        "browser_read_article" => {
            let tab_id = s("tab_id").unwrap_or("");
            let gate = fleet.check_gate(tab_id)?;
            if gate.gated {
                return Ok(text_block(serde_json::to_string_pretty(&gate).unwrap()));
            }
            let art = fleet.read_article(tab_id)?;
            if s("format") == Some("markdown") {
                Ok(text_block(format!(
                    "# {}\n\n{}",
                    art.title, art.markdown
                )))
            } else {
                Ok(text_block(serde_json::to_string_pretty(&art).unwrap()))
            }
        }
        "browser_read_articles" => {
            let urls: Vec<String> = args
                .get("urls")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let conc = args.get("concurrency").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            let items = fleet.batch_read_articles(urls, conc).await;
            Ok(text_block(serde_json::to_string_pretty(&items).unwrap()))
        }
        "browser_images" => {
            let tab_id = s("tab_id").unwrap_or("");
            let imgs = fleet.list_images(tab_id, s("query"))?;
            Ok(text_block(serde_json::to_string_pretty(&imgs).unwrap()))
        }
        "browser_view_image" => {
            let target = s("url")
                .map(|u| u.to_string())
                .or_else(|| args.get("index").and_then(|v| v.as_u64()).map(|n| n.to_string()))
                .unwrap_or_default();
            let viewed = fleet.view_image(s("tab_id"), &target, true).await?;
            let mut blocks = vec![json!({
                "type": "text",
                "text": serde_json::to_string_pretty(&json!({
                    "url": viewed.url,
                    "format": viewed.meta.format,
                    "mime_type": viewed.meta.mime_type,
                    "width": viewed.meta.width,
                    "height": viewed.meta.height,
                    "byte_len": viewed.meta.byte_len,
                    "from_cache": viewed.from_cache
                })).unwrap()
            })];
            // Emit native MCP multimodal image block so Vision-capable LLMs directly SEE the image
            if let Some(b64) = viewed.base64 {
                if matches!(
                    viewed.meta.mime_type.as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                ) {
                    blocks.push(json!({
                        "type": "image",
                        "data": b64,
                        "mimeType": viewed.meta.mime_type
                    }));
                }
            }
            Ok(blocks)
        }
        "browser_search_images" => {
            let query = s("query").unwrap_or("");
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            let provider = s("provider").unwrap_or("wikimedia");
            let res = fleet.search_images(query, limit, provider).await?;
            Ok(text_block(serde_json::to_string_pretty(&res).unwrap()))
        }
        "browser_check_gate" => {
            let tab_id = s("tab_id").unwrap_or("");
            let gate = fleet.check_gate(tab_id)?;
            Ok(text_block(serde_json::to_string_pretty(&gate).unwrap()))
        }
        "browser_act" => {
            let tab_id = s("tab_id").unwrap_or("");
            let action: AgentAction = serde_json::from_value(args.clone())
                .map_err(|e| nero_core::NeroError::Serialization(e.to_string()))?;
            let res = fleet.act(tab_id, action).await?;
            Ok(text_block(serde_json::to_string_pretty(&res).unwrap()))
        }
        "browser_eval" => {
            let tab_id = s("tab_id").unwrap_or("");
            let expression = s("expression").unwrap_or("");
            let res = fleet.eval_js(tab_id, expression)?;
            Ok(text_block(serde_json::to_string_pretty(&res).unwrap()))
        }
        "browser_extract" => {
            let tab_id = s("tab_id").unwrap_or("");
            let ext = fleet.extract(tab_id)?;
            Ok(text_block(serde_json::to_string_pretty(&ext).unwrap()))
        }
        "browser_screenshot" => {
            let tab_id = s("tab_id").unwrap_or("");
            let format = s("format").unwrap_or("png");
            if format == "png" {
                let png = fleet.screenshot_png(tab_id)?;
                let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
                Ok(vec![
                    json!({ "type": "text", "text": format!("Rendered PNG wireframe ({} bytes)", png.len()) }),
                    json!({ "type": "image", "data": b64, "mimeType": "image/png" }),
                ])
            } else {
                Ok(text_block(fleet.screenshot_svg(tab_id)?))
            }
        }
        "browser_tabs" => Ok(text_block(serde_json::to_string_pretty(&fleet.list_tabs()).unwrap())),
        "browser_close" => {
            if args.get("all").and_then(|v| v.as_bool()).unwrap_or(false) {
                let n = fleet.close_all_tabs();
                Ok(text_block(json!({ "closed": n }).to_string()))
            } else {
                let tab_id = s("tab_id").unwrap_or("");
                fleet.close_tab(tab_id)?;
                Ok(text_block(json!({ "closed": tab_id }).to_string()))
            }
        }
        "browser_memory_report" => {
            let rep = fleet.memory_report();
            let (img_n, img_bytes, img_cap) = fleet.image_cache_stats();
            Ok(text_block(
                serde_json::to_string_pretty(&json!({
                    "fleet": rep,
                    "image_cache": {
                        "entries": img_n,
                        "used_bytes": img_bytes,
                        "max_bytes": img_cap
                    }
                }))
                .unwrap(),
            ))
        }
        "browser_freeze" => {
            if let Some(tid) = s("tab_id") {
                Ok(text_block(serde_json::to_string_pretty(&fleet.freeze_tab(tid)?).unwrap()))
            } else {
                let keep = args.get("keep_active").and_then(|v| v.as_u64()).unwrap_or(16) as usize;
                let n = fleet.freeze_idle(keep);
                Ok(text_block(json!({ "frozen": n, "memory": fleet.memory_report() }).to_string()))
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
            Ok(text_block(serde_json::to_string_pretty(&list).unwrap()))
        }
        "browser_network_log" => {
            let tab_id = s("tab_id").unwrap_or("");
            Ok(text_block(serde_json::to_string_pretty(&fleet.network_log(tab_id)?).unwrap()))
        }
        "browser_search" => {
            let query = s("query").unwrap_or("");
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            let provider = s("provider").unwrap_or("wikipedia");
            let lang = s("lang");
            let res = fleet.search_web(query, limit, provider, lang).await?;
            Ok(text_block(serde_json::to_string_pretty(&res).unwrap()))
        }
        "browser_batch_act" => {
            let tab_id = s("tab_id").unwrap_or("");
            let actions: Vec<AgentAction> = args
                .get("actions")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let stop = args.get("stop_on_error").and_then(|v| v.as_bool()).unwrap_or(true);
            let res = fleet.batch_act(tab_id, actions, stop).await?;
            Ok(text_block(serde_json::to_string_pretty(&res).unwrap()))
        }
        "browser_history" => {
            let tab_id = s("tab_id").unwrap_or("");
            let dir = s("direction").unwrap_or("list");
            match dir {
                "back" => {
                    let moved = fleet.go_back(tab_id).await?;
                    Ok(text_block(serde_json::to_string_pretty(&json!({ "moved": moved.is_some(), "tab": moved })).unwrap()))
                }
                "forward" => {
                    let moved = fleet.go_forward(tab_id).await?;
                    Ok(text_block(serde_json::to_string_pretty(&json!({ "moved": moved.is_some(), "tab": moved })).unwrap()))
                }
                "reload" => {
                    let tab = fleet.reload(tab_id).await?;
                    Ok(text_block(serde_json::to_string_pretty(&tab).unwrap()))
                }
                _ => {
                    let (idx, entries) = fleet.navigation_history(tab_id)?;
                    Ok(text_block(serde_json::to_string_pretty(&json!({ "current_index": idx, "entries": entries })).unwrap()))
                }
            }
        }
        "browser_network_rules" => {
            let action = s("action").unwrap_or("list");
            match action {
                "add" => {
                    let sub = s("url_substring").unwrap_or("").to_string();
                    let rule_action = if s("rule_action").unwrap_or("block").eq_ignore_ascii_case("mock") {
                        RuleAction::Mock {
                            status: args.get("status").and_then(|v| v.as_u64()).unwrap_or(200) as u16,
                            content_type: s("content_type").unwrap_or("text/plain").to_string(),
                            body: s("body").unwrap_or("").to_string(),
                        }
                    } else {
                        RuleAction::Block
                    };
                    fleet.add_network_rule(ResourceRule { url_substring: sub, action: rule_action });
                    Ok(text_block(serde_json::to_string_pretty(&fleet.list_network_rules()).unwrap()))
                }
                "clear" => {
                    fleet.clear_network_rules();
                    Ok(text_block(json!({ "cleared": true }).to_string()))
                }
                _ => Ok(text_block(serde_json::to_string_pretty(&fleet.list_network_rules()).unwrap())),
            }
        }
        "browser_wait" => {
            let tab_id = s("tab_id").unwrap_or("");
            let matched = fleet
                .wait_for(
                    tab_id,
                    s("selector"),
                    s("text"),
                    s("url_contains"),
                    args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(5000),
                    args.get("poll_ms").and_then(|v| v.as_u64()).unwrap_or(100),
                )
                .await?;
            Ok(text_block(json!({ "matched": matched }).to_string()))
        }
        "browser_frames" => {
            let tab_id = s("tab_id").unwrap_or("");
            let frames = fleet.child_frame_docs(tab_id)?;
            Ok(text_block(serde_json::to_string_pretty(&json!({ "frames": frames })).unwrap()))
        }
        "browser_pdf" => {
            let tab_id = s("tab_id").unwrap_or("");
            let pdf = fleet.print_to_pdf(tab_id)?;
            Ok(text_block(json!({
                "bytes": pdf.len(),
                "content_type": "application/pdf",
                "valid_pdf": pdf.starts_with(b"%PDF-")
            }).to_string()))
        }
        "browser_save_profile" => {
            fleet.save_profile()?;
            Ok(text_block(json!({ "saved": true }).to_string()))
        }
        "browser_console" => {
            let tab_id = s("tab_id").unwrap_or("");
            let entries = fleet.console_log(tab_id)?;
            Ok(text_block(serde_json::to_string_pretty(&json!({ "entries": entries })).unwrap()))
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
        },
        {
            "name": "browser_read_article",
            "description": "Ultra-fast Readability article reader: strips ads/nav/boilerplate and extracts clean Markdown, sections, author, reading time, quotes, code blocks, and images.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "format": { "type": "string", "enum": ["json", "markdown"] }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_read_articles",
            "description": "Concurrently fetch and extract multiple article URLs in parallel with zero persistent DOM bloat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "urls": { "type": "array", "items": { "type": "string" } },
                    "concurrency": { "type": "integer" }
                },
                "required": ["urls"]
            }
        },
        {
            "name": "browser_images",
            "description": "Discover and optionally filter all images (<img>, <picture>, srcset, <figure>, og:image) on a tab with zero pixel RAM overhead.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "query": { "type": "string" }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_view_image",
            "description": "Fetch an image on demand (by URL or tab image index) through the 16MB bounded LRU cache and return a native multimodal image block so Vision agents can see it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "url": { "type": "string" },
                    "index": { "type": "integer" }
                }
            }
        },
        {
            "name": "browser_search_images",
            "description": "Search images rapidly via Wikimedia Commons, NASA Open Images, Openverse, or across all open tabs in the Nero fleet (provider='wikimedia'|'nasa'|'openverse'|'fleet').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer" },
                    "provider": { "type": "string", "enum": ["wikimedia", "nasa", "openverse", "fleet"] }
                },
                "required": ["query"]
            }
        },
        {
            "name": "browser_check_gate",
            "description": "Passively detect whether a tab is gated by a CAPTCHA or human-verification wall so the agent halts cleanly for human handoff.",
            "inputSchema": {
                "type": "object",
                "properties": { "tab_id": { "type": "string" } },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_search",
            "description": "Search the open web or across all open tabs in the Nero fleet (provider='wikipedia'|'hn'|'arxiv'|'fleet', optional lang='en'|'fa'|...).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "provider": { "type": "string", "enum": ["wikipedia", "hn", "arxiv", "fleet"] },
                    "lang": { "type": "string" },
                    "limit": { "type": "integer" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "browser_batch_act",
            "description": "Execute a sequence of actions (type, click, select, press, scroll, focus) on a tab in one low-latency round trip.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "actions": { "type": "array", "items": { "type": "object" } },
                    "stop_on_error": { "type": "boolean" }
                },
                "required": ["tab_id", "actions"]
            }
        },
        {
            "name": "browser_history",
            "description": "Navigate back, forward, reload, or inspect navigation history for a tab.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "direction": { "type": "string", "enum": ["back", "forward", "reload", "list"] }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_network_rules",
            "description": "Add, list, or clear fleet-wide HTTP request interception rules (block trackers or mock API responses).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["add", "list", "clear"] },
                    "url_substring": { "type": "string" },
                    "rule_action": { "type": "string", "enum": ["block", "mock"] },
                    "status": { "type": "integer" },
                    "content_type": { "type": "string" },
                    "body": { "type": "string" }
                },
                "required": ["action"]
            }
        },
        {
            "name": "browser_wait",
            "description": "Poll a tab (pumping live JS timers/microtasks) until a CSS selector, text substring, or URL substring appears, or timeout expires.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string" },
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "url_contains": { "type": "string" },
                    "timeout_ms": { "type": "integer", "default": 5000 },
                    "poll_ms": { "type": "integer", "default": 100 }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_frames",
            "description": "List real loaded child <iframe> documents (URL, origin, title, HTML) for a tab.",
            "inputSchema": {
                "type": "object",
                "properties": { "tab_id": { "type": "string" } },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_pdf",
            "description": "Generate a pure-Rust PDF 1.4 snapshot of a tab and verify its size/validity.",
            "inputSchema": {
                "type": "object",
                "properties": { "tab_id": { "type": "string" } },
                "required": ["tab_id"]
            }
        },
        {
            "name": "browser_save_profile",
            "description": "Atomically persist cookies, origin-scoped localStorage, IndexedDB, CacheStorage, and history to --profile-dir.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "browser_console",
            "description": "Read captured JavaScript console logs and errors for a tab.",
            "inputSchema": {
                "type": "object",
                "properties": { "tab_id": { "type": "string" } },
                "required": ["tab_id"]
            }
        }
    ])
}
