use nero_cdp::{dispatch_cdp, handler::{CdpRequest, CdpSessionTable}};
use nero_fleet::{BrowserFleet, FleetConfig};
use serde_json::json;

#[tokio::test]
async fn cdp_protocol_domains_end_to_end() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let mut sessions = CdpSessionTable::default();

    // Browser.getVersion
    let (resp, _) = dispatch_cdp(
        &fleet,
        &mut sessions,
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
        &mut sessions,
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
        &mut sessions,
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
        &mut sessions,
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
        &mut sessions,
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
        &mut sessions,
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
}
