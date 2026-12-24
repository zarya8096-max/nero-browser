use nero_cdp::{dispatch_cdp, handler::{CdpRequest, CdpSessionTable}};
use nero_fleet::{BrowserFleet, FleetConfig};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn cdp_protocol_domains_end_to_end() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let sessions = Arc::new(Mutex::new(CdpSessionTable::default()));

    // Browser.getVersion
    let (resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 1,
            method: "Browser.getVersion".into(),
            params: json!({}),
            session_id: None,
        },
    )
    .await;
    assert!(resp.error.is_none());
    assert_eq!(resp.result.unwrap()["protocolVersion"], "1.3");

    // Target.createTarget + attachToTarget
    let (resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 2,
            method: "Target.createTarget".into(),
            params: json!({ "url": "about:nero" }),
            session_id: None,
        },
    )
    .await;
    let tid = resp.result.unwrap()["targetId"].as_str().unwrap().to_string();

    let (resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 3,
            method: "Target.attachToTarget".into(),
            params: json!({ "targetId": tid }),
            session_id: None,
        },
    )
    .await;
    let sid = resp.result.unwrap()["sessionId"].as_str().unwrap().to_string();

    // DOM.getDocument + Accessibility.getFullAXTree + Runtime.evaluate + Page.captureScreenshot
    let (dom_resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 4,
            method: "DOM.getDocument".into(),
            params: json!({ "depth": 3 }),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    assert!(dom_resp.error.is_none());

    let (ax_resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 5,
            method: "Accessibility.getFullAXTree".into(),
            params: json!({}),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    assert!(!ax_resp.result.unwrap()["nodes"].as_array().unwrap().is_empty());

    let (shot_resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 6,
            method: "Page.captureScreenshot".into(),
            params: json!({}),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    assert!(!shot_resp.result.unwrap()["data"].as_str().unwrap().is_empty());

    // New CDP upgrades: DOM.focus, Input.insertText, Page.getLayoutMetrics, DOM.getNodeForLocation,
    // Runtime.callFunctionOn with arguments, and Browser.getBrowserContexts
    let (ctx_resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 7,
            method: "Browser.getBrowserContexts".into(),
            params: json!({}),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    assert_eq!(ctx_resp.result.unwrap()["browserContextIds"][0], "default");

    let (metrics_resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 8,
            method: "Page.getLayoutMetrics".into(),
            params: json!({}),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    assert!(metrics_resp.result.unwrap()["layoutViewport"]["clientWidth"].as_f64().unwrap() > 0.0);

    let (call_resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 9,
            method: "Runtime.callFunctionOn".into(),
            params: json!({
                "functionDeclaration": "function(a, b) { return a * 10 + b; }",
                "arguments": [{ "value": 4 }, { "value": 2 }]
            }),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    assert_eq!(call_resp.result.unwrap()["result"]["value"], 42);

    // Load form page via Page.setDocumentContent, focus input via DOM.focus, insertText via Input.insertText
    let _ = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 10,
            method: "Page.setDocumentContent".into(),
            params: json!({ "html": "<html><body><input id='q' type='text'></body></html>" }),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    let (q_resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 11,
            method: "DOM.querySelector".into(),
            params: json!({ "nodeId": 1, "selector": "#q" }),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    let q_nid = q_resp.result.unwrap()["nodeId"].as_u64().unwrap();
    let _ = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 12,
            method: "DOM.focus".into(),
            params: json!({ "nodeId": q_nid }),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    let _ = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 13,
            method: "Input.insertText".into(),
            params: json!({ "text": "hello cdp" }),
            session_id: Some(sid.clone()),
        },
    )
    .await;
    let (val_resp, _) = dispatch_cdp(
        &fleet,
        &sessions,
        None,
        CdpRequest {
            id: 14,
            method: "Runtime.evaluate".into(),
            params: json!({ "expression": "document.getElementById('q').value" }),
            session_id: Some(sid),
        },
    )
    .await;
    assert_eq!(val_resp.result.unwrap()["result"]["value"], "hello cdp");
}
