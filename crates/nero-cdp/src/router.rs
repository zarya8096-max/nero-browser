use crate::handler::{dispatch_cdp, CdpRequest, CdpSessionTable};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use nero_fleet::{BrowserEvent, BrowserFleet};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use parking_lot::Mutex;
use tokio::sync::mpsc;

#[derive(Clone)]
pub struct CdpState {
    pub fleet: Arc<BrowserFleet>,
    pub public_host: String,
}

pub fn cdp_router(state: CdpState) -> Router {
    Router::new()
        .route("/json/version", get(json_version))
        .route("/json", get(json_list))
        .route("/json/list", get(json_list))
        .route("/json/new", get(json_new).put(json_new))
        .route("/json/close/:id", get(json_close))
        .route("/json/protocol", get(json_protocol))
        .route("/devtools/browser", get(ws_browser))
        .route("/devtools/browser/:id", get(ws_browser))
        .route("/devtools/page/:id", get(ws_page))
        .with_state(state)
}

async fn json_version(State(state): State<CdpState>) -> Json<Value> {
    let prof = state.fleet.config.read().default_profile.clone();
    Json(json!({
        "Browser": prof.cdp_product_string(),
        "Protocol-Version": "1.3",
        "User-Agent": prof.user_agent,
        "V8-Version": "QuickJS-NG-ES2023",
        "WebKit-Version": "537.36 (NeroArena)",
        "webSocketDebuggerUrl": format!("ws://{}/devtools/browser", state.public_host)
    }))
}

async fn json_list(State(state): State<CdpState>) -> Json<Value> {
    let items: Vec<Value> = state
        .fleet
        .list_tabs()
        .into_iter()
        .map(|t| {
            json!({
                "description": "",
                "devtoolsFrontendUrl": "",
                "id": t.id,
                "title": t.title,
                "type": "page",
                "url": t.url,
                "webSocketDebuggerUrl": format!("ws://{}/devtools/page/{}", state.public_host, t.id)
            })
        })
        .collect();
    Json(Value::Array(items))
}

#[derive(Deserialize)]
struct NewTabQuery {
    url: Option<String>,
}

async fn json_new(State(state): State<CdpState>, Query(q): Query<NewTabQuery>) -> Json<Value> {
    match state.fleet.create_tab(q.url.as_deref(), None).await {
        Ok(t) => Json(json!({
            "id": t.id,
            "title": t.title,
            "type": "page",
            "url": t.url,
            "webSocketDebuggerUrl": format!("ws://{}/devtools/page/{}", state.public_host, t.id)
        })),
        Err(e) => Json(json!({ "error": e.to_string() })),
    }
}

async fn json_close(State(state): State<CdpState>, Path(id): Path<String>) -> String {
    match state.fleet.close_tab(&id) {
        Ok(()) => "Target is closing".into(),
        Err(e) => format!("Error: {e}"),
    }
}

async fn json_protocol() -> Json<Value> {
    Json(json!({
        "version": { "major": "1", "minor": "3" },
        "domains": [
            "Browser", "Target", "Page", "DOM", "DOMSnapshot", "Accessibility",
            "Runtime", "Input", "Network", "Fetch", "CSS", "Emulation", "Storage",
            "Performance", "Security", "Log", "Nero"
        ]
    }))
}

async fn ws_browser(ws: WebSocketUpgrade, State(state): State<CdpState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_cdp_socket(socket, state.fleet, None))
}

async fn ws_page(
    ws: WebSocketUpgrade,
    Path(id): Path<String>,
    State(state): State<CdpState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_cdp_socket(socket, state.fleet, Some(id)))
}

async fn handle_cdp_socket(
    socket: WebSocket,
    fleet: Arc<BrowserFleet>,
    default_tab: Option<String>,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();

    // Dedicated writer task so concurrent command replies and real-time events never block
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(Message::Text(msg)).await.is_err() {
                break;
            }
        }
    });

    let sessions = Arc::new(Mutex::new(CdpSessionTable::default()));

    // Live BrowserEvent -> CDP event broadcaster (Network.*, Fetch.requestPaused, Page.*, Runtime.*, Target.*)
    let mut ev_rx = fleet.subscribe_events();
    let ev_sessions = Arc::clone(&sessions);
    let ev_tx = out_tx.clone();
    let ev_default_tab = default_tab.clone();
    let forwarder = tokio::spawn(async move {
        while let Ok(ev) = ev_rx.recv().await {
            let (net_on, fetch_on, page_on, runtime_on, target_on, sid_for_tab) = {
                let s = ev_sessions.lock();
                let tab_of_ev = event_tab_id(&ev);
                let sid = tab_of_ev.and_then(|tid| s.session_for_tab(tid));
                (
                    s.network_enabled,
                    s.fetch_enabled,
                    s.page_enabled,
                    s.runtime_enabled,
                    s.target_discover,
                    sid,
                )
            };
            if let Some(target_tid) = ev_default_tab.as_deref() {
                if let Some(etid) = event_tab_id(&ev) {
                    if etid != target_tid {
                        continue;
                    }
                }
            }
            let payload = browser_event_to_cdp(
                &ev,
                net_on,
                fetch_on,
                page_on,
                runtime_on,
                target_on,
                sid_for_tab.as_deref(),
            );
            if let Some(v) = payload {
                if ev_tx.send(v.to_string()).is_err() {
                    break;
                }
            }
        }
    });

    // Spawn each incoming CDP command concurrently so `Page.navigate` awaiting
    // `Fetch.requestPaused` can never deadlock against incoming `Fetch.fulfillRequest`!
    while let Some(Ok(msg)) = ws_rx.next().await {
        match msg {
            Message::Text(text) => {
                let parsed: std::result::Result<CdpRequest, _> = serde_json::from_str(&text);
                match parsed {
                    Ok(req) => {
                        let fleet = Arc::clone(&fleet);
                        let sessions = Arc::clone(&sessions);
                        let default_tab = default_tab.clone();
                        let out_tx = out_tx.clone();
                        tokio::spawn(async move {
                            let (resp, events) =
                                dispatch_cdp(&fleet, &sessions, default_tab.as_deref(), req).await;
                            if let Ok(s) = serde_json::to_string(&resp) {
                                let _ = out_tx.send(s);
                            }
                            for ev in events {
                                if let Ok(s) = serde_json::to_string(&ev) {
                                    let _ = out_tx.send(s);
                                }
                            }
                        });
                    }
                    Err(e) => {
                        let err = json!({
                            "id": 0,
                            "error": { "code": -32700, "message": format!("parse error: {e}") }
                        });
                        let _ = out_tx.send(err.to_string());
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    forwarder.abort();
    drop(out_tx);
    let _ = writer.await;
}

fn event_tab_id(ev: &BrowserEvent) -> Option<&str> {
    match ev {
        BrowserEvent::NetworkRequestWillBeSent { tab_id, .. }
        | BrowserEvent::NetworkResponseReceived { tab_id, .. }
        | BrowserEvent::NetworkLoadingFinished { tab_id, .. }
        | BrowserEvent::NetworkLoadingFailed { tab_id, .. }
        | BrowserEvent::PageFrameStartedLoading { tab_id }
        | BrowserEvent::PageFrameNavigated { tab_id, .. }
        | BrowserEvent::PageDomContentEventFired { tab_id }
        | BrowserEvent::PageLoadEventFired { tab_id }
        | BrowserEvent::PageFrameStoppedLoading { tab_id }
        | BrowserEvent::PageDialogOpening { tab_id, .. }
        | BrowserEvent::RuntimeConsoleApiCalled { tab_id, .. }
        | BrowserEvent::RuntimeExceptionThrown { tab_id, .. }
        | BrowserEvent::RuntimeBindingCalled { tab_id, .. }
        | BrowserEvent::TargetCreated { tab_id, .. }
        | BrowserEvent::TargetDestroyed { tab_id } => Some(tab_id.as_str()),
        BrowserEvent::FetchRequestPaused { .. } => None,
    }
}

fn browser_event_to_cdp(
    ev: &BrowserEvent,
    net_on: bool,
    fetch_on: bool,
    page_on: bool,
    runtime_on: bool,
    target_on: bool,
    session_id: Option<&str>,
) -> Option<Value> {
    let mut obj = match ev {
        BrowserEvent::NetworkRequestWillBeSent {
            request_id,
            url,
            method,
            headers,
            resource_type,
            ..
        } if net_on => json!({
            "method": "Network.requestWillBeSent",
            "params": {
                "requestId": request_id,
                "request": { "url": url, "method": method, "headers": headers },
                "type": resource_type,
                "timestamp": 0.0
            }
        }),
        BrowserEvent::NetworkResponseReceived {
            request_id,
            url,
            status,
            mime_type,
            protocol,
            remote_ip,
            headers,
            resource_type,
            ..
        } if net_on => json!({
            "method": "Network.responseReceived",
            "params": {
                "requestId": request_id,
                "type": resource_type,
                "response": {
                    "url": url,
                    "status": status,
                    "mimeType": mime_type,
                    "protocol": protocol,
                    "remoteIPAddress": remote_ip,
                    "headers": headers
                }
            }
        }),
        BrowserEvent::NetworkLoadingFinished {
            request_id,
            encoded_bytes,
            ..
        } if net_on => json!({
            "method": "Network.loadingFinished",
            "params": { "requestId": request_id, "encodedDataLength": encoded_bytes }
        }),
        BrowserEvent::NetworkLoadingFailed {
            request_id,
            error_text,
            resource_type,
            ..
        } if net_on => json!({
            "method": "Network.loadingFailed",
            "params": { "requestId": request_id, "errorText": error_text, "type": resource_type }
        }),
        BrowserEvent::FetchRequestPaused {
            request_id,
            url,
            method,
            headers,
            resource_type,
        } if fetch_on => json!({
            "method": "Fetch.requestPaused",
            "params": {
                "requestId": request_id,
                "request": { "url": url, "method": method, "headers": headers },
                "resourceType": resource_type
            }
        }),
        BrowserEvent::PageFrameStartedLoading { tab_id } if page_on => json!({
            "method": "Page.frameStartedLoading",
            "params": { "frameId": tab_id }
        }),
        BrowserEvent::PageFrameStoppedLoading { tab_id } if page_on => json!({
            "method": "Page.frameStoppedLoading",
            "params": { "frameId": tab_id }
        }),
        BrowserEvent::PageDialogOpening {
            kind,
            message,
            default_prompt,
            ..
        } if page_on => json!({
            "method": "Page.javascriptDialogOpening",
            "params": {
                "type": kind,
                "message": message,
                "defaultPrompt": default_prompt.clone().unwrap_or_default()
            }
        }),
        BrowserEvent::RuntimeConsoleApiCalled {
            level,
            text,
            timestamp_ms,
            ..
        } if runtime_on => json!({
            "method": "Runtime.consoleAPICalled",
            "params": {
                "type": level,
                "args": [{ "type": "string", "value": text }],
                "timestamp": timestamp_ms
            }
        }),
        BrowserEvent::RuntimeExceptionThrown { text, .. } if runtime_on => json!({
            "method": "Runtime.exceptionThrown",
            "params": {
                "timestamp": 0.0,
                "exceptionDetails": { "text": text, "lineNumber": 0, "columnNumber": 0 }
            }
        }),
        BrowserEvent::RuntimeBindingCalled {
            name,
            payload,
            ..
        } if runtime_on => json!({
            "method": "Runtime.bindingCalled",
            "params": {
                "name": name,
                "payload": payload,
                "executionContextId": 1
            }
        }),
        BrowserEvent::TargetCreated {
            tab_id,
            url,
            context_id,
        } if target_on => json!({
            "method": "Target.targetCreated",
            "params": {
                "targetInfo": {
                    "targetId": tab_id,
                    "type": "page",
                    "url": url,
                    "title": "",
                    "attached": false,
                    "browserContextId": context_id
                }
            }
        }),
        BrowserEvent::TargetDestroyed { tab_id } if target_on => json!({
            "method": "Target.targetDestroyed",
            "params": { "targetId": tab_id }
        }),
        _ => return None,
    };
    if let Some(sid) = session_id {
        if let Some(map) = obj.as_object_mut() {
            map.insert("sessionId".into(), json!(sid));
        }
    }
    Some(obj)
}
