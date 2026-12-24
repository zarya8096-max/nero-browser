use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use nero_cdp::{cdp_router, CdpState};
use nero_fleet::{BrowserFleet, FleetConfig};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn cdp_websocket_streams_network_events_and_fetch_interception_without_deadlock() {
    // 1. Target HTTP server
    let site_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site_addr = site_listener.local_addr().unwrap();
    let site_srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = site_listener.accept().await else { break };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let html = r#"<!DOCTYPE html><html><head><title>WS Test</title></head><body><div id="init">no</div><div id="mocked">pending</div></body></html>"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                    html.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    // 2. Real CDP WebSocket server
    let fleet = BrowserFleet::new(FleetConfig::default());
    let cdp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdp_addr = cdp_listener.local_addr().unwrap();
    let app = cdp_router(CdpState {
        fleet,
        public_host: cdp_addr.to_string(),
    });
    let cdp_srv = tokio::spawn(async move {
        let _ = axum::serve(cdp_listener, app).await;
    });

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{cdp_addr}/devtools/browser"))
        .await
        .unwrap();

    // Create tab and attach
    ws.send(Message::Text(
        json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}})
            .to_string(),
    ))
    .await
    .unwrap();
    let tid = recv_reply(&mut ws, 1).await["result"]["targetId"]
        .as_str()
        .unwrap()
        .to_string();

    ws.send(Message::Text(
        json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid}})
            .to_string(),
    ))
    .await
    .unwrap();
    let sid = recv_reply(&mut ws, 2).await["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_string();

    // Enable Network, Page, Runtime, and Fetch interception for `*intercepted*`
    for (id, method, params) in [
        (3, "Network.enable", json!({})),
        (4, "Page.enable", json!({})),
        (5, "Runtime.enable", json!({})),
        (
            6,
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*intercepted*"}]}),
        ),
        (
            7,
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": "window.__STEALTH_INIT = 'ok';"}),
        ),
    ] {
        ws.send(Message::Text(
            json!({"id": id, "method": method, "params": params, "sessionId": sid}).to_string(),
        ))
        .await
        .unwrap();
        let r = recv_reply(&mut ws, id).await;
        assert!(r.get("error").is_none(), "error in {method}: {r}");
    }

    // Navigate to real local HTTP site and collect streaming Network events
    ws.send(Message::Text(
        json!({
            "id": 8,
            "method": "Page.navigate",
            "params": {"url": format!("http://{site_addr}/")},
            "sessionId": sid
        })
        .to_string(),
    ))
    .await
    .unwrap();

    let mut saw_req = false;
    let mut saw_resp = false;
    let mut saw_nav_reply = false;
    let mut doc_req_id = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(saw_req && saw_resp && saw_nav_reply) && tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), ws.next()).await
        {
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v.get("id").and_then(|x| x.as_u64()) == Some(8) {
                saw_nav_reply = true;
            } else if v.get("method").and_then(|x| x.as_str()) == Some("Network.requestWillBeSent") {
                saw_req = true;
                doc_req_id = v["params"]["requestId"].as_str().unwrap_or("").to_string();
            } else if v.get("method").and_then(|x| x.as_str()) == Some("Network.responseReceived") {
                saw_resp = true;
            }
        }
    }
    assert!(saw_nav_reply && saw_req && saw_resp, "missing streaming network events");

    // Fetch exact response body by requestId
    ws.send(Message::Text(
        json!({
            "id": 9,
            "method": "Network.getResponseBody",
            "params": {"requestId": doc_req_id},
            "sessionId": sid
        })
        .to_string(),
    ))
    .await
    .unwrap();
    let body_reply = recv_reply(&mut ws, 9).await;
    assert!(body_reply["result"]["body"]
        .as_str()
        .unwrap()
        .contains("WS Test"));

    // Trigger a live fetch() to `*intercepted*` — MUST emit Fetch.requestPaused & fulfill cleanly!
    ws.send(Message::Text(
        json!({
            "id": 10,
            "method": "Runtime.evaluate",
            "params": {
                "expression": "(async () => ({ init: window.__STEALTH_INIT, api: await (await fetch('https://fake.local/intercepted')).json() }))()",
                "awaitPromise": true
            },
            "sessionId": sid
        })
        .to_string(),
    ))
    .await
    .unwrap();

    let mut eval_val = Value::Null;
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(5);
    while eval_val.is_null() && tokio::time::Instant::now() < deadline2 {
        if let Ok(Some(Ok(Message::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), ws.next()).await
        {
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v.get("method").and_then(|x| x.as_str()) == Some("Fetch.requestPaused") {
                let paused_id = v["params"]["requestId"].as_str().unwrap().to_string();
                let body_b64 = base64::engine::general_purpose::STANDARD
                    .encode(r#"{"from":"cdp-fetch-fulfill"}"#);
                ws.send(Message::Text(
                    json!({
                        "id": 11,
                        "method": "Fetch.fulfillRequest",
                        "params": {
                            "requestId": paused_id,
                            "responseCode": 200,
                            "responseHeaders": [{"name": "Content-Type", "value": "application/json"}],
                            "body": body_b64
                        },
                        "sessionId": sid
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            } else if v.get("id").and_then(|x| x.as_u64()) == Some(10) {
                eval_val = v;
            }
        }
    }
    assert_eq!(eval_val["result"]["result"]["value"]["init"], "ok");
    assert_eq!(
        eval_val["result"]["result"]["value"]["api"]["from"],
        "cdp-fetch-fulfill"
    );

    // Verify Page.printToPDF over CDP
    ws.send(Message::Text(
        json!({"id": 12, "method": "Page.printToPDF", "params": {}, "sessionId": sid}).to_string(),
    ))
    .await
    .unwrap();
    let pdf_b64 = recv_reply(&mut ws, 12).await["result"]["data"]
        .as_str()
        .unwrap()
        .to_string();
    let pdf_bytes = base64::engine::general_purpose::STANDARD
        .decode(pdf_b64)
        .unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4\n"));

    site_srv.abort();
    cdp_srv.abort();
}

async fn recv_reply(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    id: u64,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), ws.next()).await
        {
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                return v;
            }
        }
    }
    panic!("timed out waiting for CDP reply id={id}");
}
