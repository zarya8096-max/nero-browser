use base64::Engine;
use bytes::Bytes;
use nero_ax::SnapshotMode;
use nero_core::{NeroError, Result};
use nero_dom::NodeId;
use nero_fleet::{
    AgentAction, BrowserFleet, BulkTabInput, InterceptDecision, ResourceRule, RuleAction,
    SecurityPolicy,
};
use nero_net::Cookie;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CdpRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    #[serde(rename = "sessionId")]
    pub session_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CdpResponse {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<CdpError>,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CdpError {
    pub code: i32,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Default)]
pub struct CdpSessionTable {
    /// sessionId -> tabId
    pub sessions: HashMap<String, String>,
    pub network_enabled: bool,
    pub fetch_enabled: bool,
    pub page_enabled: bool,
    pub runtime_enabled: bool,
    pub target_discover: bool,
    pub target_auto_attach: bool,
}

impl CdpSessionTable {
    pub fn attach(&mut self, tab_id: String) -> String {
        let sid = format!("sid-{}", &Uuid::new_v4().simple().to_string()[..12]);
        self.sessions.insert(sid.clone(), tab_id);
        sid
    }

    pub fn resolve<'a>(&'a self, session_id: Option<&str>, default_tab: Option<&'a str>) -> Option<String> {
        if let Some(sid) = session_id {
            if let Some(tid) = self.sessions.get(sid) {
                return Some(tid.clone());
            }
        }
        default_tab.map(|s| s.to_string())
    }

    pub fn session_for_tab(&self, tab_id: &str) -> Option<String> {
        self.sessions
            .iter()
            .find(|(_, v)| v.as_str() == tab_id)
            .map(|(k, _)| k.clone())
    }
}

/// Dispatches any Chrome DevTools Protocol v1.3 command against `BrowserFleet`.
/// Uses a lock-free async architecture: the `Mutex<CdpSessionTable>` is never held across `.await`.
pub async fn dispatch_cdp(
    fleet: &Arc<BrowserFleet>,
    sessions: &Arc<Mutex<CdpSessionTable>>,
    default_tab_id: Option<&str>,
    req: CdpRequest,
) -> (CdpResponse, Vec<CdpEvent>) {
    let mut events = Vec::new();
    let target_tab = sessions
        .lock()
        .resolve(req.session_id.as_deref(), default_tab_id);

    let res = execute_method(
        fleet,
        sessions,
        target_tab.as_deref(),
        &req.method,
        &req.params,
        req.session_id.clone(),
        &mut events,
    )
    .await;

    let response = match res {
        Ok(val) => CdpResponse {
            id: req.id,
            result: Some(val),
            error: None,
            session_id: req.session_id,
        },
        Err(e) => {
            let code = match &e {
                NeroError::Cdp { code, .. } => *code,
                NeroError::TabNotFound(_) | NeroError::NodeNotFound(_) => -32000,
                _ => -32603,
            };
            CdpResponse {
                id: req.id,
                result: None,
                error: Some(CdpError {
                    code,
                    message: e.to_string(),
                }),
                session_id: req.session_id,
            }
        }
    };

    (response, events)
}

async fn execute_method(
    fleet: &Arc<BrowserFleet>,
    sessions: &Arc<Mutex<CdpSessionTable>>,
    tab_id: Option<&str>,
    method: &str,
    params: &Value,
    session_id: Option<String>,
    events: &mut Vec<CdpEvent>,
) -> Result<Value> {
    let require_tab = || -> Result<&str> {
        tab_id.ok_or_else(|| NeroError::Cdp {
            code: -32000,
            message: format!("method {method} requires an attached page target"),
        })
    };

    match method {
        // ==================== Browser ====================
        "Browser.getVersion" => {
            let prof = fleet.config.read().default_profile.clone();
            Ok(json!({
                "protocolVersion": "1.3",
                "product": prof.cdp_product_string(),
                "revision": "@nero-browser-1.0.0",
                "userAgent": prof.user_agent,
                "jsVersion": "QuickJS-NG-ES2023"
            }))
        }
        "Browser.getWindowForTarget" => {
            let vp = fleet.config.read().default_profile.viewport;
            Ok(json!({
                "windowId": 1,
                "bounds": { "left": 0, "top": 0, "width": vp.width, "height": vp.height, "windowState": "normal" }
            }))
        }
        "Browser.close" => {
            fleet.close_all_tabs();
            Ok(json!({}))
        }
        "Browser.getBrowserContexts" => {
            Ok(json!({ "browserContextIds": fleet.list_contexts() }))
        }

        // ==================== Target ====================
        "Target.setDiscoverTargets" => {
            sessions.lock().target_discover = params
                .get("discover")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(json!({}))
        }
        "Target.setAutoAttach" => {
            let auto = params
                .get("autoAttach")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let flatten = params
                .get("flatten")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            sessions.lock().target_auto_attach = auto;
            if auto {
                let existing = fleet.list_tabs();
                for t in existing {
                    let sid = sessions.lock().attach(t.id.clone());
                    events.push(CdpEvent {
                        method: "Target.attachedToTarget".into(),
                        params: json!({
                            "sessionId": sid,
                            "targetInfo": {
                                "targetId": t.id,
                                "type": "page",
                                "title": t.title,
                                "url": t.url,
                                "attached": true,
                                "canAccessOpener": false,
                                "browserContextId": t.context_id
                            },
                            "waitingForDebugger": false
                        }),
                        session_id: if flatten { None } else { session_id.clone() },
                    });
                }
            }
            Ok(json!({}))
        }
        "Target.getTargetInfo" => {
            let tid = params
                .get("targetId")
                .and_then(|v| v.as_str())
                .or(tab_id)
                .ok_or_else(|| NeroError::Cdp {
                    code: -32602,
                    message: "missing targetId".into(),
                })?;
            let t = fleet.tab_info(tid)?;
            Ok(json!({
                "targetInfo": {
                    "targetId": t.id,
                    "type": "page",
                    "title": t.title,
                    "url": t.url,
                    "attached": true,
                    "canAccessOpener": false,
                    "browserContextId": t.context_id
                }
            }))
        }
        "Target.getTargets" => {
            let infos: Vec<Value> = fleet
                .list_tabs()
                .into_iter()
                .map(|t| {
                    json!({
                        "targetId": t.id,
                        "type": "page",
                        "title": t.title,
                        "url": t.url,
                        "attached": false,
                        "canAccessOpener": false,
                        "browserContextId": t.context_id
                    })
                })
                .collect();
            Ok(json!({ "targetInfos": infos }))
        }
        "Target.createTarget" => {
            let url = params.get("url").and_then(|v| v.as_str());
            let ctx = params.get("browserContextId").and_then(|v| v.as_str());
            let info = fleet.create_tab(url, ctx).await?;
            Ok(json!({ "targetId": info.id }))
        }
        "Target.closeTarget" => {
            let tid = params
                .get("targetId")
                .and_then(|v| v.as_str())
                .ok_or_else(|| NeroError::Cdp {
                    code: -32602,
                    message: "missing targetId".into(),
                })?;
            fleet.close_tab(tid)?;
            Ok(json!({ "success": true }))
        }
        "Target.attachToTarget" => {
            let tid = params
                .get("targetId")
                .and_then(|v| v.as_str())
                .ok_or_else(|| NeroError::Cdp {
                    code: -32602,
                    message: "missing targetId".into(),
                })?;
            let _ = fleet.tab_info(tid)?;
            let sid = sessions.lock().attach(tid.to_string());
            let info = fleet.tab_info(tid)?;
            events.push(CdpEvent {
                method: "Target.attachedToTarget".into(),
                params: json!({
                    "sessionId": sid,
                    "targetInfo": {
                        "targetId": info.id,
                        "type": "page",
                        "title": info.title,
                        "url": info.url,
                        "attached": true,
                        "browserContextId": info.context_id
                    },
                    "waitingForDebugger": false
                }),
                session_id: None,
            });
            Ok(json!({ "sessionId": sid }))
        }
        "Target.detachFromTarget" => {
            if let Some(sid) = params.get("sessionId").and_then(|v| v.as_str()) {
                sessions.lock().sessions.remove(sid);
            }
            Ok(json!({}))
        }
        "Target.activateTarget" => {
            let tid = params.get("targetId").and_then(|v| v.as_str()).unwrap_or("");
            if !tid.is_empty() {
                let _ = fleet.tab_info(tid)?;
            }
            Ok(json!({}))
        }
        "Target.createBrowserContext" => {
            let ctx_id = fleet.create_context(None);
            Ok(json!({ "browserContextId": ctx_id }))
        }
        "Target.disposeBrowserContext" => {
            let ctx_id = params
                .get("browserContextId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            fleet.dispose_context(ctx_id)?;
            Ok(json!({}))
        }

        // ==================== Page ====================
        "Page.enable" => {
            sessions.lock().page_enabled = true;
            Ok(json!({}))
        }
        "Page.disable" => {
            sessions.lock().page_enabled = false;
            Ok(json!({}))
        }
        "Page.setLifecycleEventsEnabled" | "Page.bringToFront" => Ok(json!({})),
        "Page.addScriptToEvaluateOnNewDocument" => {
            let tid = require_tab()?;
            let src = params
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let id = fleet.add_init_script(tid, src)?;
            Ok(json!({ "identifier": id }))
        }
        "Page.removeScriptToEvaluateOnNewDocument" => {
            let tid = require_tab()?;
            let id = params
                .get("identifier")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let _ = fleet.remove_init_script(tid, id)?;
            Ok(json!({}))
        }
        "Page.handleJavaScriptDialog" => {
            let accept = params
                .get("accept")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let prompt_text = params
                .get("promptText")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            fleet.set_dialog_policy(accept, prompt_text);
            Ok(json!({}))
        }
        "Page.navigate" => {
            let tid = require_tab()?;
            let url = params
                .get("url")
                .and_then(|v| v.as_str())
                .ok_or_else(|| NeroError::Cdp {
                    code: -32602,
                    message: "missing url".into(),
                })?;
            let info = fleet.navigate(tid, url).await?;
            let loader_id = format!("loader-{}", &Uuid::new_v4().simple().to_string()[..8]);
            events.push(CdpEvent {
                method: "Page.frameNavigated".into(),
                params: json!({
                    "frame": {
                        "id": tid,
                        "loaderId": loader_id,
                        "url": info.url,
                        "mimeType": "text/html",
                        "securityOrigin": info.url
                    }
                }),
                session_id: session_id.clone(),
            });
            events.push(CdpEvent {
                method: "Page.domContentEventFired".into(),
                params: json!({ "timestamp": 0.0 }),
                session_id: session_id.clone(),
            });
            events.push(CdpEvent {
                method: "Page.loadEventFired".into(),
                params: json!({ "timestamp": 0.0 }),
                session_id,
            });
            Ok(json!({ "frameId": tid, "loaderId": loader_id }))
        }
        "Page.reload" => {
            let tid = require_tab()?;
            let _ = fleet.reload(tid).await?;
            Ok(json!({}))
        }
        "Page.getNavigationHistory" => {
            let tid = require_tab()?;
            let (idx, entries) = fleet.navigation_history(tid)?;
            Ok(json!({
                "currentIndex": idx,
                "entries": entries.into_iter().map(|e| json!({
                    "id": e.id,
                    "url": e.url,
                    "userTypedURL": e.url,
                    "title": e.title,
                    "transitionType": "link"
                })).collect::<Vec<_>>()
            }))
        }
        "Page.navigateToHistoryEntry" => {
            let tid = require_tab()?;
            let eid = params.get("entryId").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            fleet.navigate_to_history_entry(tid, eid).await?;
            Ok(json!({}))
        }
        "Page.goBack" => {
            let tid = require_tab()?;
            let moved = fleet.go_back(tid).await?;
            Ok(json!({ "navigated": moved.is_some(), "tab": moved }))
        }
        "Page.goForward" => {
            let tid = require_tab()?;
            let moved = fleet.go_forward(tid).await?;
            Ok(json!({ "navigated": moved.is_some(), "tab": moved }))
        }
        "Page.getLayoutMetrics" => {
            let tid = require_tab()?;
            let (vw, vh, sx, sy, cw, ch) = fleet.layout_metrics(tid)?;
            Ok(json!({
                "layoutViewport": { "pageX": sx, "pageY": sy, "clientWidth": vw, "clientHeight": vh },
                "visualViewport": { "offsetX": 0.0, "offsetY": 0.0, "pageX": sx, "pageY": sy, "clientWidth": vw, "clientHeight": vh, "scale": 1.0 },
                "contentSize": { "x": 0.0, "y": 0.0, "width": cw, "height": ch }
            }))
        }
        "Page.getFrameTree" => {
            let tid = require_tab()?;
            let info = fleet.tab_info(tid)?;
            let frame_docs = fleet.child_frame_docs(tid).unwrap_or_default();
            let child_frames: Vec<Value> = if !frame_docs.is_empty() {
                frame_docs
                    .into_iter()
                    .map(|f| {
                        json!({
                            "frame": {
                                "id": f.id,
                                "parentId": tid,
                                "loaderId": "loader-sub",
                                "url": f.url,
                                "name": f.title,
                                "mimeType": "text/html",
                                "securityOrigin": f.origin
                            },
                            "childFrames": []
                        })
                    })
                    .collect()
            } else {
                fleet
                    .child_frames(tid)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(fid, furl)| {
                        json!({
                            "frame": {
                                "id": fid,
                                "parentId": tid,
                                "loaderId": "loader-sub",
                                "url": furl,
                                "mimeType": "text/html",
                                "securityOrigin": nero_fleet::tab::origin_of(&furl)
                            },
                            "childFrames": []
                        })
                    })
                    .collect()
            };
            Ok(json!({
                "frameTree": {
                    "frame": {
                        "id": tid,
                        "loaderId": "loader-0",
                        "url": info.url,
                        "mimeType": "text/html",
                        "securityOrigin": nero_fleet::tab::origin_of(&info.url)
                    },
                    "childFrames": child_frames
                }
            }))
        }
        "Page.setDocumentContent" => {
            let tid = require_tab()?;
            let html = params.get("html").and_then(|v| v.as_str()).unwrap_or("");
            fleet.set_document_content(tid, html)?;
            Ok(json!({}))
        }
        "Page.captureScreenshot" => {
            let tid = require_tab()?;
            let full_page = params
                .get("captureBeyondViewport")
                .or_else(|| params.get("fullPage"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let png = fleet.screenshot_png_opts(tid, full_page)?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(png);
            Ok(json!({ "data": b64 }))
        }
        "Page.printToPDF" => {
            let tid = require_tab()?;
            let pdf = fleet.print_to_pdf(tid)?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(pdf);
            Ok(json!({ "data": b64 }))
        }

        // ==================== DOM ====================
        "DOM.enable" | "DOM.disable" => Ok(json!({})),
        "DOM.getDocument" => {
            let tid = require_tab()?;
            let depth = params.get("depth").and_then(|v| v.as_i64()).unwrap_or(2) as i32;
            let root = fleet.describe_dom_tree(tid, depth)?;
            Ok(json!({ "root": root }))
        }
        "DOM.getFlattenedDocument" => {
            let tid = require_tab()?;
            let depth = params.get("depth").and_then(|v| v.as_i64()).unwrap_or(-1) as i32;
            let root = fleet.describe_dom_tree(tid, depth)?;
            let mut flat = Vec::new();
            fn flatten_node(n: &Value, out: &mut Vec<Value>) {
                let mut copy = n.clone();
                let children = copy.as_object_mut().and_then(|m| m.remove("children"));
                out.push(copy);
                if let Some(Value::Array(arr)) = children {
                    for c in arr {
                        flatten_node(&c, out);
                    }
                }
            }
            flatten_node(&root, &mut flat);
            Ok(json!({ "nodes": flat }))
        }
        "DOM.querySelector" => {
            let tid = require_tab()?;
            let node_id = params.get("nodeId").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let sel = params.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            let root = NodeId(node_id.saturating_sub(1));
            let found = fleet.query_selector(tid, root, sel)?;
            Ok(json!({ "nodeId": found.map(|n| n.0 + 1).unwrap_or(0) }))
        }
        "DOM.querySelectorAll" => {
            let tid = require_tab()?;
            let node_id = params.get("nodeId").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let sel = params.get("selector").and_then(|v| v.as_str()).unwrap_or("");
            let root = NodeId(node_id.saturating_sub(1));
            let found: Vec<u32> = fleet
                .query_selector_all(tid, root, sel)?
                .into_iter()
                .map(|n| n.0 + 1)
                .collect();
            Ok(json!({ "nodeIds": found }))
        }
        "DOM.getOuterHTML" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            let html = fleet.outer_html(tid, nid)?;
            Ok(json!({ "outerHTML": html }))
        }
        "DOM.setOuterHTML" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            let html = params.get("outerHTML").and_then(|v| v.as_str()).unwrap_or("");
            fleet.set_outer_html(tid, nid, html)?;
            Ok(json!({}))
        }
        "DOM.getAttributes" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            let attrs = fleet.get_attributes(tid, nid)?;
            Ok(json!({ "attributes": attrs }))
        }
        "DOM.setAttributeValue" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let value = params.get("value").and_then(|v| v.as_str()).unwrap_or("");
            fleet.set_attribute(tid, nid, name, value)?;
            Ok(json!({}))
        }
        "DOM.removeNode" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            fleet.remove_node(tid, nid)?;
            Ok(json!({}))
        }
        "DOM.getBoxModel" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            let bm = fleet.get_box_model(tid, nid)?;
            Ok(json!({
                "model": {
                    "content": bm.content.to_cdp_quad(),
                    "padding": bm.padding.to_cdp_quad(),
                    "border": bm.border.to_cdp_quad(),
                    "margin": bm.margin.to_cdp_quad(),
                    "width": bm.border.width as i32,
                    "height": bm.border.height as i32
                }
            }))
        }
        "DOM.getContentQuads" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            let bm = fleet.get_box_model(tid, nid)?;
            Ok(json!({ "quads": [bm.content.to_cdp_quad()] }))
        }
        "DOM.scrollIntoViewIfNeeded" => Ok(json!({})),
        "DOM.resolveNode" => {
            let nid = extract_node_id(params);
            Ok(json!({
                "object": {
                    "type": "object",
                    "subtype": "node",
                    "objectId": format!("node-{}", nid.0),
                    "description": format!("Element#{}", nid.0)
                }
            }))
        }
        "DOM.focus" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            fleet.focus_node(tid, nid)?;
            Ok(json!({}))
        }
        "DOM.getNodeForLocation" => {
            let tid = require_tab()?;
            let x = params.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let y = params.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            if let Some(nid) = fleet.hit_test(tid, x, y)? {
                Ok(json!({ "backendNodeId": nid.0, "nodeId": nid.0 + 1 }))
            } else {
                Ok(json!({ "backendNodeId": 0, "nodeId": 0 }))
            }
        }

        // ==================== DOMSnapshot ====================
        "DOMSnapshot.captureSnapshot" => {
            let tid = require_tab()?;
            let info = fleet.tab_info(tid)?;
            let snap = fleet.snapshot(tid, SnapshotMode::Full, 128_000)?;
            Ok(json!({
                "documents": [{
                    "documentURL": info.url,
                    "title": info.title,
                    "nodeCount": info.node_count,
                    "interactiveRefs": snap.refs
                }],
                "strings": []
            }))
        }

        // ==================== Accessibility ====================
        "Accessibility.enable" | "Accessibility.disable" => Ok(json!({})),
        "Accessibility.getFullAXTree" | "Accessibility.getPartialAXTree" => {
            let tid = require_tab()?;
            let nodes = fleet.ax_tree(tid)?;
            Ok(json!({ "nodes": nodes }))
        }

        // ==================== Runtime ====================
        "Runtime.enable" => {
            sessions.lock().runtime_enabled = true;
            events.push(CdpEvent {
                method: "Runtime.executionContextCreated".into(),
                params: json!({
                    "context": {
                        "id": 1,
                        "origin": "",
                        "name": "main",
                        "auxData": { "isDefault": true, "type": "default" }
                    }
                }),
                session_id,
            });
            Ok(json!({}))
        }
        "Runtime.disable" => {
            sessions.lock().runtime_enabled = false;
            Ok(json!({}))
        }
        "Runtime.runIfWaitingForDebugger" => Ok(json!({})),
        "Runtime.releaseObject" | "Runtime.removeBinding" => Ok(json!({})),
        "Runtime.addBinding" => {
            let tid = require_tab()?;
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if !name.is_empty() {
                fleet.add_binding(tid, name)?;
            }
            Ok(json!({}))
        }
        "Runtime.getProperties" => Ok(json!({ "result": [] })),
        "Runtime.compileScript" => {
            let expr = params.get("expression").and_then(|v| v.as_str()).unwrap_or("");
            let valid = !expr.is_empty();
            Ok(json!({ "scriptId": if valid { "nero-script-1" } else { "" } }))
        }
        "Runtime.runScript" => {
            let tid = require_tab()?;
            let expr = params.get("expression").and_then(|v| v.as_str()).unwrap_or("undefined");
            let res = fleet.eval_js_async(tid, expr, true).await?;
            Ok(json!({ "result": res.result }))
        }
        "Runtime.evaluate" => {
            let tid = require_tab()?;
            let expr = params
                .get("expression")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let await_promise = params
                .get("awaitPromise")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let eval = fleet.eval_js_async(tid, expr, await_promise).await?;
            for entry in eval.console {
                events.push(CdpEvent {
                    method: "Runtime.consoleAPICalled".into(),
                    params: json!({
                        "type": entry.level,
                        "args": [{ "type": "string", "value": entry.text }],
                        "timestamp": entry.timestamp_ms
                    }),
                    session_id: session_id.clone(),
                });
            }
            if let Some(ex) = eval.exception {
                Ok(json!({
                    "result": eval.result,
                    "exceptionDetails": {
                        "text": ex,
                        "lineNumber": 0,
                        "columnNumber": 0
                    }
                }))
            } else {
                Ok(json!({ "result": eval.result }))
            }
        }
        "Runtime.callFunctionOn" => {
            let tid = require_tab()?;
            let decl = params
                .get("functionDeclaration")
                .and_then(|v| v.as_str())
                .unwrap_or("function(){}");
            let args_js = params
                .get("arguments")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .map(|a| {
                            a.get("value")
                                .map(|val| serde_json::to_string(val).unwrap_or_else(|_| "null".into()))
                                .unwrap_or_else(|| "undefined".into())
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let eval = fleet.eval_js(tid, &format!("({decl})({args_js})"))?;
            if let Some(ex) = eval.exception {
                Ok(json!({
                    "result": eval.result,
                    "exceptionDetails": { "text": ex, "lineNumber": 0, "columnNumber": 0 }
                }))
            } else {
                Ok(json!({ "result": eval.result }))
            }
        }

        // ==================== Input ====================
        "Input.dispatchMouseEvent" => {
            let tid = require_tab()?;
            let ev_type = params.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let x = params.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let y = params.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            // Fire click once on mouseReleased (prevents double-click on pressed+released)
            if ev_type == "mouseReleased" {
                let _ = fleet
                    .act(
                        tid,
                        AgentAction::Click {
                            target: None,
                            x: Some(x),
                            y: Some(y),
                        },
                    )
                    .await;
            }
            Ok(json!({}))
        }
        "Input.dispatchKeyEvent" => {
            let tid = require_tab()?;
            let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("");
            if !key.is_empty() {
                let _ = fleet.act(tid, AgentAction::Press { key: key.into() }).await;
            }
            Ok(json!({}))
        }
        "Input.insertText" => {
            let tid = require_tab()?;
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let _ = fleet.insert_text(tid, text)?;
            Ok(json!({}))
        }

        // ==================== Network & Storage ====================
        "Network.enable" => {
            sessions.lock().network_enabled = true;
            Ok(json!({}))
        }
        "Network.disable" => {
            sessions.lock().network_enabled = false;
            Ok(json!({}))
        }
        "Network.setBlockedURLs" => {
            let urls: Vec<String> = params
                .get("urls")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            fleet.set_blocked_urls(urls);
            Ok(json!({}))
        }
        "Network.setCacheDisabled" => {
            let disabled = params
                .get("cacheDisabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            fleet.set_cache_disabled(disabled);
            Ok(json!({}))
        }
        "Network.getCookies" | "Storage.getCookies" | "Network.getAllCookies" => {
            let urls: Option<Vec<String>> = params.get("urls").and_then(|v| {
                v.as_array().map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
            });
            let cookies = fleet.get_cookies(tab_id, urls.as_deref())?;
            Ok(json!({ "cookies": cookies }))
        }
        "Network.emulateNetworkConditions" => Ok(json!({})),
        "Storage.getUsageAndQuota" => {
            let mut usage = 0usize;
            if let Ok(ctx) = fleet.get_context("default") {
                for map in ctx.origin_storage.read().values() {
                    for (k, v) in map {
                        usage += k.len() + v.len();
                    }
                }
                for map in ctx.origin_idb.read().values() {
                    for v in map.values() {
                        usage += v.to_string().len();
                    }
                }
                for map in ctx.origin_caches.read().values() {
                    for v in map.values() {
                        usage += v.to_string().len();
                    }
                }
            }
            Ok(json!({
                "usage": usage,
                "quota": 512 * 1024 * 1024u64,
                "overrideActive": false,
                "usageBreakdown": []
            }))
        }
        "Network.setCookie" => {
            let c = Cookie {
                name: params.get("name").and_then(|v| v.as_str()).unwrap_or("").into(),
                value: params.get("value").and_then(|v| v.as_str()).unwrap_or("").into(),
                domain: params.get("domain").and_then(|v| v.as_str()).unwrap_or("").into(),
                path: params.get("path").and_then(|v| v.as_str()).unwrap_or("/").into(),
                expires: params.get("expires").and_then(|v| v.as_i64()),
                http_only: params.get("httpOnly").and_then(|v| v.as_bool()).unwrap_or(false),
                secure: params.get("secure").and_then(|v| v.as_bool()).unwrap_or(false),
                same_site: params.get("sameSite").and_then(|v| v.as_str()).unwrap_or("Lax").into(),
            };
            fleet.set_cookie(tab_id, c)?;
            Ok(json!({ "success": true }))
        }
        "Storage.setCookies" => {
            if let Some(arr) = params.get("cookies").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Ok(c) = serde_json::from_value::<Cookie>(item.clone()) {
                        fleet.set_cookie(tab_id, c)?;
                    }
                }
            }
            Ok(json!({}))
        }
        "Network.deleteCookies" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let domain = params.get("domain").and_then(|v| v.as_str());
            fleet.delete_cookies(tab_id, name, domain)?;
            Ok(json!({}))
        }
        "Network.clearBrowserCookies" | "Storage.clearDataForOrigin" => {
            fleet.clear_cookies(tab_id)?;
            Ok(json!({}))
        }
        "Network.setExtraHTTPHeaders" => {
            let tid = require_tab()?;
            let mut hdrs = Vec::new();
            if let Some(obj) = params.get("headers").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    if let Some(vs) = v.as_str() {
                        hdrs.push((k.clone(), vs.to_string()));
                    }
                }
            }
            fleet.set_extra_headers(tid, hdrs)?;
            Ok(json!({}))
        }
        "Network.setUserAgentOverride" | "Emulation.setUserAgentOverride" => {
            let tid = require_tab()?;
            let ua = params
                .get("userAgent")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let al = params
                .get("acceptLanguage")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let pl = params
                .get("platform")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            fleet.set_user_agent(tid, ua, al, pl)?;
            Ok(json!({}))
        }
        "Network.getResponseBody" => {
            let tid = require_tab()?;
            if let Some(req_id) = params.get("requestId").and_then(|v| v.as_str()) {
                if let Some(stored) = fleet.response_body(tid, req_id)? {
                    if stored.is_binary {
                        return Ok(json!({
                            "body": base64::engine::general_purpose::STANDARD.encode(&stored.body),
                            "base64Encoded": true
                        }));
                    }
                    return Ok(json!({
                        "body": String::from_utf8_lossy(&stored.body),
                        "base64Encoded": false
                    }));
                }
            }
            let body = fleet.last_response_body(tid)?;
            Ok(json!({ "body": body, "base64Encoded": false }))
        }

        // ==================== Fetch (Real Request Interception) ====================
        "Fetch.enable" => {
            let mut patterns = Vec::new();
            if let Some(arr) = params.get("patterns").and_then(|v| v.as_array()) {
                for p in arr {
                    let pat = p
                        .get("urlPattern")
                        .and_then(|v| v.as_str())
                        .unwrap_or("*")
                        .to_string();
                    let rt = p
                        .get("resourceType")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    patterns.push((pat, rt));
                }
            }
            fleet.fetch_hub.enable(patterns);
            sessions.lock().fetch_enabled = true;
            Ok(json!({}))
        }
        "Fetch.disable" => {
            fleet.fetch_hub.disable();
            sessions.lock().fetch_enabled = false;
            Ok(json!({}))
        }
        "Fetch.continueRequest" => {
            let req_id = params
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let url = params.get("url").and_then(|v| v.as_str()).map(|s| s.to_string());
            let method = params.get("method").and_then(|v| v.as_str()).map(|s| s.to_string());
            let headers = params.get("headers").and_then(|v| v.as_array()).map(|arr| {
                arr.iter()
                    .filter_map(|h| {
                        Some((
                            h.get("name")?.as_str()?.to_string(),
                            h.get("value")?.as_str()?.to_string(),
                        ))
                    })
                    .collect()
            });
            let post_data = params
                .get("postData")
                .and_then(|v| v.as_str())
                .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok());
            fleet.fetch_hub.resolve(
                req_id,
                InterceptDecision::Continue {
                    url,
                    method,
                    headers,
                    post_data,
                },
            );
            Ok(json!({}))
        }
        "Fetch.failRequest" => {
            let req_id = params
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let reason = params
                .get("errorReason")
                .and_then(|v| v.as_str())
                .unwrap_or("Aborted")
                .to_string();
            fleet
                .fetch_hub
                .resolve(req_id, InterceptDecision::Fail { reason });
            Ok(json!({}))
        }
        "Fetch.fulfillRequest" => {
            let req_id = params
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let status = params
                .get("responseCode")
                .and_then(|v| v.as_u64())
                .unwrap_or(200) as u16;
            let headers: Vec<(String, String)> = params
                .get("responseHeaders")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|h| {
                            Some((
                                h.get("name")?.as_str()?.to_string(),
                                h.get("value")?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let body = params
                .get("body")
                .and_then(|v| v.as_str())
                .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                .map(Bytes::from)
                .unwrap_or_default();
            fleet.fetch_hub.resolve(
                req_id,
                InterceptDecision::Fulfill {
                    status,
                    headers,
                    body,
                },
            );
            Ok(json!({}))
        }

        // ==================== CSS & Emulation ====================
        "CSS.enable" | "CSS.disable" => Ok(json!({})),
        "CSS.getComputedStyleForNode" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            let props = fleet.get_computed_style(tid, nid)?;
            let arr: Vec<Value> = props
                .into_iter()
                .map(|(name, value)| json!({ "name": name, "value": value }))
                .collect();
            Ok(json!({ "computedStyle": arr }))
        }
        "CSS.getMatchedStylesForNode" => {
            let tid = require_tab()?;
            let nid = extract_node_id(params);
            let rules = fleet.get_matched_styles(tid, nid)?;
            let matched: Vec<Value> = rules
                .into_iter()
                .map(|(sel, decls)| {
                    let css_props: Vec<Value> = decls
                        .into_iter()
                        .map(|(name, value, important)| json!({ "name": name, "value": value, "important": important }))
                        .collect();
                    json!({
                        "rule": {
                            "selectorList": { "text": sel },
                            "style": { "cssProperties": css_props }
                        }
                    })
                })
                .collect();
            Ok(json!({ "matchedCSSRules": matched }))
        }
        "CSS.getInlineStylesForNode" => Ok(json!({ "inlineStyle": { "cssProperties": [] } })),
        "Emulation.setEmulatedMedia" => {
            let tid = require_tab()?;
            let media = params.get("media").and_then(|v| v.as_str());
            let features: Vec<(String, String)> = params
                .get("features")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|f| {
                            Some((
                                f.get("name")?.as_str()?.to_string(),
                                f.get("value")?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            fleet.set_emulated_media(tid, media, &features)?;
            Ok(json!({}))
        }
        "Page.getResourceTree" => {
            let tid = require_tab()?;
            let info = fleet.tab_info(tid)?;
            Ok(json!({
                "frameTree": {
                    "frame": {
                        "id": tid,
                        "url": info.url,
                        "securityOrigin": nero_fleet::tab::origin_of(&info.url),
                        "mimeType": "text/html"
                    },
                    "resources": []
                }
            }))
        }
        "Page.createIsolatedWorld" => Ok(json!({ "executionContextId": 2 })),
        "Page.setBypassCSP" => Ok(json!({})),
        "Page.getAppManifest" => {
            let tid = require_tab()?;
            let info = fleet.tab_info(tid)?;
            Ok(json!({ "url": info.url, "errors": [], "data": "" }))
        }
        "Log.enable" | "Log.disable" | "Security.enable" | "Security.disable" => Ok(json!({})),
        "Emulation.setDeviceMetricsOverride" => {
            let tid = require_tab()?;
            let w = params.get("width").and_then(|v| v.as_u64()).unwrap_or(1280) as u32;
            let h = params.get("height").and_then(|v| v.as_u64()).unwrap_or(720) as u32;
            let dsf = params
                .get("deviceScaleFactor")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0) as f32;
            let mobile = params.get("mobile").and_then(|v| v.as_bool()).unwrap_or(false);
            fleet.set_device_metrics(tid, w, h, dsf, mobile)?;
            Ok(json!({}))
        }
        "Emulation.setTimezoneOverride" | "Emulation.setLocaleOverride" => Ok(json!({})),

        // ==================== Performance ====================
        "Performance.enable" | "Performance.disable" => Ok(json!({})),
        "Performance.getMetrics" => {
            let rep = fleet.memory_report();
            Ok(json!({
                "metrics": [
                    { "name": "ProcessRSSBytes", "value": rep.process_rss_bytes },
                    { "name": "BudgetBytes", "value": rep.budget_bytes },
                    { "name": "TotalTabs", "value": rep.total_tabs },
                    { "name": "HotTabs", "value": rep.hot_tabs },
                    { "name": "WarmTabs", "value": rep.warm_tabs },
                    { "name": "FrozenTabs", "value": rep.frozen_tabs },
                    { "name": "AvgBytesPerTab", "value": rep.avg_bytes_per_tab }
                ]
            }))
        }

        // ==================== Nero Custom Agent Super-Domain ====================
        "Nero.getMemoryReport" => Ok(serde_json::to_value(fleet.memory_report()).unwrap()),
        "Nero.saveProfile" => {
            fleet.save_profile()?;
            Ok(json!({ "saved": true }))
        }
        "Nero.bulkCreateTabs" => {
            let specs: Vec<BulkTabInput> = params
                .get("tabs")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let created = fleet.bulk_create_tabs(specs).await?;
            Ok(json!({ "created": created.len(), "tabs": created }))
        }
        "Nero.freezeTab" => {
            let tid = params
                .get("tabId")
                .and_then(|v| v.as_str())
                .or(tab_id)
                .ok_or_else(|| NeroError::Cdp {
                    code: -32602,
                    message: "missing tabId".into(),
                })?;
            Ok(serde_json::to_value(fleet.freeze_tab(tid)?).unwrap())
        }
        "Nero.thawTab" => {
            let tid = params
                .get("tabId")
                .and_then(|v| v.as_str())
                .or(tab_id)
                .ok_or_else(|| NeroError::Cdp {
                    code: -32602,
                    message: "missing tabId".into(),
                })?;
            Ok(serde_json::to_value(fleet.thaw_tab(tid)?).unwrap())
        }
        "Nero.freezeIdle" => {
            let keep = params.get("keepActive").and_then(|v| v.as_u64()).unwrap_or(16) as usize;
            let frozen = fleet.freeze_idle(keep);
            Ok(json!({ "frozen": frozen }))
        }
        "Nero.getAgentSnapshot" => {
            let tid = require_tab()?;
            let mode = params
                .get("mode")
                .and_then(|v| v.as_str())
                .map(|s| match s {
                    "interactive" => SnapshotMode::Interactive,
                    "full" => SnapshotMode::Full,
                    "markdown" => SnapshotMode::Markdown,
                    "axtree" => SnapshotMode::AxTree,
                    _ => SnapshotMode::Compact,
                })
                .unwrap_or(SnapshotMode::Compact);
            let max_chars = params.get("maxChars").and_then(|v| v.as_u64()).unwrap_or(32_000) as usize;
            Ok(serde_json::to_value(fleet.snapshot(tid, mode, max_chars)?).unwrap())
        }
        "Nero.act" => {
            let tid = require_tab()?;
            let action: AgentAction = serde_json::from_value(params.clone()).map_err(|e| {
                NeroError::Cdp {
                    code: -32602,
                    message: format!("invalid Nero.act payload: {e}"),
                }
            })?;
            Ok(serde_json::to_value(fleet.act(tid, action).await?).unwrap())
        }
        "Nero.extract" => {
            let tid = require_tab()?;
            Ok(serde_json::to_value(fleet.extract(tid)?).unwrap())
        }
        "Nero.readArticle" => {
            let tid = require_tab()?;
            Ok(serde_json::to_value(fleet.read_article(tid)?).unwrap())
        }
        "Nero.batchReadArticles" => {
            let urls: Vec<String> = params
                .get("urls")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let conc = params.get("concurrency").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            let items = fleet.batch_read_articles(urls, conc).await;
            Ok(json!({ "count": items.len(), "articles": items }))
        }
        "Nero.listImages" => {
            let tid = require_tab()?;
            let q = params.get("query").and_then(|v| v.as_str());
            let imgs = fleet.list_images(tid, q)?;
            Ok(json!({ "count": imgs.len(), "images": imgs }))
        }
        "Nero.viewImage" => {
            let target = params
                .get("url")
                .or_else(|| params.get("index"))
                .and_then(|v| {
                    v.as_str()
                        .map(|s| s.to_string())
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                })
                .ok_or_else(|| NeroError::Cdp {
                    code: -32602,
                    message: "missing url or index".into(),
                })?;
            let include_b64 = params
                .get("includeBase64")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let viewed = fleet.view_image(tab_id, &target, include_b64).await?;
            Ok(serde_json::to_value(viewed).unwrap())
        }
        "Nero.searchImages" => {
            let query = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            let provider = params
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or("wikimedia");
            let results = fleet.search_images(query, limit, provider).await?;
            Ok(json!({ "count": results.len(), "results": results }))
        }
        "Nero.checkGate" => {
            let tid = require_tab()?;
            Ok(serde_json::to_value(fleet.check_gate(tid)?).unwrap())
        }
        "Nero.escalateTab" => {
            let tid = require_tab()?;
            Ok(serde_json::to_value(fleet.escalate_tab(tid).await?).unwrap())
        }
        "Nero.search" => {
            let query = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            let provider = params.get("provider").and_then(|v| v.as_str()).unwrap_or("wikipedia");
            let lang = params.get("lang").and_then(|v| v.as_str());
            let results = fleet.search_web(query, limit, provider, lang).await?;
            Ok(json!({ "count": results.len(), "results": results }))
        }
        "Nero.batchAct" => {
            let tid = require_tab()?;
            let actions: Vec<AgentAction> = params
                .get("actions")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let stop = params
                .get("stopOnError")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(serde_json::to_value(fleet.batch_act(tid, actions, stop).await?).unwrap())
        }
        "Nero.addNetworkRule" => {
            let sub = params
                .get("urlSubstring")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let kind = params.get("action").and_then(|v| v.as_str()).unwrap_or("block");
            let action = if kind.eq_ignore_ascii_case("mock") {
                RuleAction::Mock {
                    status: params.get("status").and_then(|v| v.as_u64()).unwrap_or(200) as u16,
                    content_type: params
                        .get("contentType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("text/plain")
                        .to_string(),
                    body: params
                        .get("body")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                }
            } else {
                RuleAction::Block
            };
            fleet.add_network_rule(ResourceRule {
                url_substring: sub,
                action,
            });
            Ok(json!({ "rules": fleet.list_network_rules() }))
        }
        "Nero.clearNetworkRules" => {
            fleet.clear_network_rules();
            Ok(json!({ "ok": true }))
        }
        "Nero.getSecurityPolicy" => Ok(serde_json::to_value(fleet.security_policy()).unwrap()),
        "Nero.setSecurityPolicy" => {
            let policy: SecurityPolicy = serde_json::from_value(params.clone()).map_err(|e| {
                NeroError::Cdp {
                    code: -32602,
                    message: format!("invalid security policy: {e}"),
                }
            })?;
            fleet.set_security_policy(policy.clone());
            Ok(serde_json::to_value(policy).unwrap())
        }
        "Nero.setProxy" => {
            let url = params
                .get("url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            fleet.set_proxy(url)?;
            Ok(json!({ "ok": true }))
        }
        "Nero.getFrames" => {
            let tid = require_tab()?;
            let frames = fleet.child_frame_docs(tid)?;
            Ok(json!({ "frames": frames }))
        }
        "Nero.waitFor" => {
            let tid = require_tab()?;
            let matched = fleet
                .wait_for(
                    tid,
                    params.get("selector").and_then(|v| v.as_str()),
                    params.get("text").and_then(|v| v.as_str()),
                    params.get("urlContains").and_then(|v| v.as_str()),
                    params.get("timeoutMs").and_then(|v| v.as_u64()).unwrap_or(5000),
                    params.get("pollMs").and_then(|v| v.as_u64()).unwrap_or(100),
                )
                .await?;
            Ok(json!({ "matched": matched }))
        }

        // Gracefully no-op ancillary DevTools init domains
        m if m.starts_with("Security.")
            || m.starts_with("Log.")
            || m.starts_with("Overlay.")
            || m.starts_with("Inspector.") =>
        {
            Ok(json!({}))
        }

        other => Err(NeroError::Cdp {
            code: -32601,
            message: format!("CDP method not found: {other}"),
        }),
    }
}

fn extract_node_id(params: &Value) -> NodeId {
    if let Some(bid) = params.get("backendNodeId").and_then(|v| v.as_u64()) {
        return NodeId(bid as u32);
    }
    let nid = params.get("nodeId").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
    NodeId(nid.saturating_sub(1))
}
