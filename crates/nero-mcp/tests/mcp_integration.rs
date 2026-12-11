use nero_fleet::{BrowserFleet, FleetConfig};
use nero_mcp::{handle_mcp_request, McpRequest};
use serde_json::json;

#[tokio::test]
async fn mcp_agent_tool_flow() {
    let fleet = BrowserFleet::new(FleetConfig::default());

    let init = handle_mcp_request(
        &fleet,
        McpRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(1)),
            method: "initialize".into(),
            params: json!({}),
        },
    )
    .await
    .unwrap();
    assert_eq!(init.result.unwrap()["serverInfo"]["name"], "nero-browser");

    let list = handle_mcp_request(
        &fleet,
        McpRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(2)),
            method: "tools/list".into(),
            params: json!({}),
        },
    )
    .await
    .unwrap();
    assert!(list.result.unwrap()["tools"].as_array().unwrap().len() >= 20);

    let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";
    let open = handle_mcp_request(
        &fleet,
        McpRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(3)),
            method: "tools/call".into(),
            params: json!({
                "name": "browser_open",
                "arguments": {
                    "url": "https://mcp.nero.local",
                    "html": format!("<html><head><title>MCP Test</title></head><body><article><h1>Hello</h1><p>Clean readable body text for agent ingestion.</p><img src=\"{tiny_png}\" alt=\"Demo Icon\"></article><button>Go</button></body></html>")
                }
            }),
        },
    )
    .await
    .unwrap();
    let text = open.result.unwrap()["content"][0]["text"].as_str().unwrap().to_string();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    let tab_id = parsed["id"].as_str().unwrap().to_string();

    let snap = handle_mcp_request(
        &fleet,
        McpRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(4)),
            method: "tools/call".into(),
            params: json!({
                "name": "browser_snapshot",
                "arguments": { "tab_id": tab_id, "mode": "interactive" }
            }),
        },
    )
    .await
    .unwrap();
    let snap_text = snap.result.unwrap()["content"][0]["text"].as_str().unwrap().to_string();
    assert!(snap_text.contains("[@e1] button \"Go\""));

    // Verify native multimodal MCP image content block for Vision agents
    let view = handle_mcp_request(
        &fleet,
        McpRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(5)),
            method: "tools/call".into(),
            params: json!({
                "name": "browser_view_image",
                "arguments": { "tab_id": tab_id, "index": 0 }
            }),
        },
    )
    .await
    .unwrap();
    let content = view.result.unwrap()["content"].as_array().unwrap().clone();
    assert_eq!(content.len(), 2);
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");

    // Verify new MCP tools: browser_search (fleet) + browser_batch_act + browser_network_rules
    assert_eq!(
        handle_mcp_request(
            &fleet,
            McpRequest {
                jsonrpc: Some("2.0".into()),
                id: Some(json!(6)),
                method: "tools/list".into(),
                params: json!({}),
            },
        )
        .await
        .unwrap()
        .result
        .unwrap()["tools"]
            .as_array()
            .unwrap()
            .len(),
        24
    );

    let search_resp = handle_mcp_request(
        &fleet,
        McpRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(7)),
            method: "tools/call".into(),
            params: json!({
                "name": "browser_search",
                "arguments": { "query": "readable body text", "provider": "fleet", "limit": 5 }
            }),
        },
    )
    .await
    .unwrap();
    let search_txt = search_resp.result.unwrap()["content"][0]["text"].as_str().unwrap().to_string();
    assert!(search_txt.contains("MCP Test"));
}
