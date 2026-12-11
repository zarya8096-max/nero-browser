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
    assert!(list.result.unwrap()["tools"].as_array().unwrap().len() >= 14);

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
                    "html": "<html><head><title>MCP Test</title></head><body><button>Go</button></body></html>"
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
}
