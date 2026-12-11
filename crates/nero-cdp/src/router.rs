use crate::handler::{dispatch_cdp, CdpRequest, CdpSessionTable};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use nero_fleet::BrowserFleet;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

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
        "V8-Version": "NeroJS-ES2024",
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
            "Runtime", "Input", "Network", "CSS", "Emulation", "Storage", "Performance", "Nero"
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
    mut socket: WebSocket,
    fleet: Arc<BrowserFleet>,
    default_tab: Option<String>,
) {
    let mut sessions = CdpSessionTable::default();
    while let Some(Ok(msg)) = socket.recv().await {
        match msg {
            Message::Text(text) => {
                let parsed: std::result::Result<CdpRequest, _> = serde_json::from_str(&text);
                match parsed {
                    Ok(req) => {
                        let (resp, events) =
                            dispatch_cdp(&fleet, &mut sessions, default_tab.as_deref(), req).await;
                        if let Ok(s) = serde_json::to_string(&resp) {
                            let _ = socket.send(Message::Text(s)).await;
                        }
                        for ev in events {
                            if let Ok(s) = serde_json::to_string(&ev) {
                                let _ = socket.send(Message::Text(s)).await;
                            }
                        }
                    }
                    Err(e) => {
                        let err = json!({
                            "id": 0,
                            "error": { "code": -32700, "message": format!("parse error: {e}") }
                        });
                        let _ = socket.send(Message::Text(err.to_string())).await;
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
}
