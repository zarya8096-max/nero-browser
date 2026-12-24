use nero_cdp::handler::{dispatch_cdp, CdpRequest, CdpSessionTable};
use nero_fleet::{BrowserFleet, FleetConfig};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;

async fn send(
    fleet: &Arc<BrowserFleet>,
    sessions: &Arc<Mutex<CdpSessionTable>>,
    sid: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> (nero_cdp::handler::CdpResponse, Vec<nero_cdp::handler::CdpEvent>) {
    dispatch_cdp(
        fleet,
        sessions,
        None,
        CdpRequest {
            id: 1,
            method: method.into(),
            params,
            session_id: sid.map(|s| s.to_string()),
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cdp_v3_auto_attach_emulated_media_matched_styles_and_quads() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let sessions = Arc::new(Mutex::new(CdpSessionTable::default()));

    let tab = fleet
        .create_tab_with_html(
            "https://example.org/",
            r#"<!DOCTYPE html><html><head><style>
              .hero { color: #111111; }
              @media (prefers-color-scheme: dark) { .hero { color: #fafafa; } }
            </style></head><body><h1 id="h" class="hero">Hello</h1></body></html>"#,
            None,
            false,
        )
        .unwrap();

    // Target.setAutoAttach with flatten=true must attach existing tab and emit Target.attachedToTarget
    let (resp, evs) = send(
        &fleet,
        &sessions,
        None,
        "Target.setAutoAttach",
        json!({ "autoAttach": true, "flatten": true }),
    )
    .await;
    assert!(resp.error.is_none());
    let attached = evs
        .iter()
        .find(|e| e.method == "Target.attachedToTarget")
        .expect("missing Target.attachedToTarget");
    let sid = attached.params["sessionId"].as_str().unwrap().to_string();

    // Query #h nodeId
    let (doc_r, _) = send(&fleet, &sessions, Some(&sid), "DOM.getDocument", json!({})).await;
    let root_id = doc_r.result.unwrap()["root"]["nodeId"].as_u64().unwrap();
    let (q_r, _) = send(
        &fleet,
        &sessions,
        Some(&sid),
        "DOM.querySelector",
        json!({ "nodeId": root_id, "selector": "#h" }),
    )
    .await;
    let nid = q_r.result.unwrap()["nodeId"].as_u64().unwrap();

    // DOM.getContentQuads
    let (quad_r, _) = send(
        &fleet,
        &sessions,
        Some(&sid),
        "DOM.getContentQuads",
        json!({ "nodeId": nid }),
    )
    .await;
    assert_eq!(quad_r.result.unwrap()["quads"][0].as_array().unwrap().len(), 8);

    // Emulation.setEmulatedMedia dark mode flips CSS computed color & matched rules
    let (em_r, _) = send(
        &fleet,
        &sessions,
        Some(&sid),
        "Emulation.setEmulatedMedia",
        json!({ "media": "screen", "features": [{ "name": "prefers-color-scheme", "value": "dark" }] }),
    )
    .await;
    assert!(em_r.error.is_none());

    let (cs_r, _) = send(
        &fleet,
        &sessions,
        Some(&sid),
        "CSS.getComputedStyleForNode",
        json!({ "nodeId": nid }),
    )
    .await;
    let color = cs_r.result.unwrap()["computedStyle"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "color")
        .unwrap()["value"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(color, "rgb(250, 250, 250)");

    let (ms_r, _) = send(
        &fleet,
        &sessions,
        Some(&sid),
        "CSS.getMatchedStylesForNode",
        json!({ "nodeId": nid }),
    )
    .await;
    assert!(ms_r.result.unwrap()["matchedCSSRules"].as_array().unwrap().len() >= 2);

    // Runtime.addBinding + Page.getResourceTree + Browser.getWindowForTarget
    let (b_r, _) = send(&fleet, &sessions, Some(&sid), "Runtime.addBinding", json!({ "name": "sendToHost" })).await;
    assert!(b_r.error.is_none());
    let (rt_r, _) = send(&fleet, &sessions, Some(&sid), "Page.getResourceTree", json!({})).await;
    assert_eq!(rt_r.result.unwrap()["frameTree"]["frame"]["url"], "https://example.org/");
    let (w_r, _) = send(&fleet, &sessions, None, "Browser.getWindowForTarget", json!({})).await;
    assert!(w_r.result.unwrap()["bounds"]["width"].as_u64().unwrap() >= 120);

    let _ = tab;
}
