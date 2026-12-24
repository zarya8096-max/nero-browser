use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use nero_ax::SnapshotMode;
use nero_cdp::{cdp_router, CdpState};
use nero_core::NeroError;
use nero_fleet::{AgentAction, BrowserFleet, BulkTabInput, ResourceRule, RuleAction, SecurityPolicy};
use nero_mcp::{handle_mcp_request, McpRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::cors::{AllowOrigin, CorsLayer};

#[derive(Clone)]
pub struct AppState {
    pub fleet: Arc<BrowserFleet>,
}

#[allow(dead_code)]
pub fn build_app(fleet: Arc<BrowserFleet>, public_host: String) -> Router {
    build_app_with_options(fleet, public_host, None, false)
}

pub fn build_app_with_options(
    fleet: Arc<BrowserFleet>,
    public_host: String,
    auth_token: Option<String>,
    cors_allow_all: bool,
) -> Router {
    let cdp = cdp_router(CdpState {
        fleet: Arc::clone(&fleet),
        public_host,
    });
    let state = AppState { fleet };

    let api = Router::new()
        .route("/", get(dashboard))
        .route("/health", get(health))
        .route("/healthz", get(health))
        .route("/metrics", get(prometheus_metrics))
        .route("/mcp", post(http_mcp))
        .route("/v1/memory", get(memory_report))
        .route("/v1/security", get(get_security_policy).post(set_security_policy))
        .route("/v1/proxy", post(set_proxy))
        .route("/v1/profile/save", post(save_profile))
        .route("/v1/freeze-idle", post(freeze_idle))
        .route("/v1/contexts", get(list_contexts).post(create_context))
        .route("/v1/contexts/:id", delete(dispose_context))
        .route("/v1/tabs", get(list_tabs).post(create_tab).delete(close_all_tabs))
        .route("/v1/tabs/bulk", post(bulk_create_tabs))
        .route("/v1/tabs/:id", get(get_tab).delete(close_tab))
        .route("/v1/tabs/:id/navigate", post(navigate_tab))
        .route("/v1/tabs/:id/content", post(set_content))
        .route("/v1/tabs/:id/init-scripts", post(add_init_script))
        .route("/v1/tabs/:id/snapshot", get(snapshot_tab))
        .route("/v1/tabs/:id/axtree", get(axtree_tab))
        .route("/v1/tabs/:id/extract", get(extract_tab))
        .route("/v1/tabs/:id/article", get(article_tab))
        .route("/v1/tabs/:id/images", get(images_tab))
        .route("/v1/tabs/:id/images/:idx", get(view_tab_image))
        .route("/v1/tabs/:id/gate", get(gate_tab))
        .route("/v1/articles/read", post(batch_read_articles))
        .route("/v1/search", get(search_web_route))
        .route("/v1/images/search", get(search_images))
        .route("/v1/images/view", post(view_any_image))
        .route("/v1/network/rules", get(list_network_rules).post(add_network_rule).delete(clear_network_rules))
        .route("/v1/tabs/:id/eval", post(eval_tab))
        .route("/v1/tabs/:id/act", post(act_tab))
        .route("/v1/tabs/:id/batch-act", post(batch_act_tab))
        .route("/v1/tabs/:id/back", post(go_back_tab))
        .route("/v1/tabs/:id/forward", post(go_forward_tab))
        .route("/v1/tabs/:id/screenshot", get(screenshot_tab))
        .route("/v1/tabs/:id/pdf", get(pdf_tab))
        .route("/v1/tabs/:id/frames", get(frames_tab))
        .route("/v1/tabs/:id/wait", post(wait_tab))
        .route("/v1/tabs/:id/freeze", post(freeze_tab))
        .route("/v1/tabs/:id/thaw", post(thaw_tab))
        .route("/v1/tabs/:id/escalate", post(escalate_tab))
        .route("/v1/tabs/:id/network", get(network_log))
        .route("/v1/tabs/:id/network/:req_id/body", get(network_response_body))
        .route("/v1/tabs/:id/console", get(console_log))
        .route("/v1/stress", post(stress_spawn))
        .with_state(state);

    let cors = if cors_allow_all {
        CorsLayer::permissive()
    } else {
        CorsLayer::new().allow_origin(AllowOrigin::predicate(|origin, _| {
            let s = origin.as_bytes();
            s.starts_with(b"http://127.0.0.1")
                || s.starts_with(b"http://localhost")
                || s.starts_with(b"http://[::1]")
        }))
    };

    let mut router = api
        .merge(cdp)
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
        .layer(cors);

    if let Some(expected) = auth_token.filter(|t| !t.is_empty()) {
        let token = Arc::new(expected);
        router = router.layer(middleware::from_fn(move |req: Request, next: Next| {
            let expected = Arc::clone(&token);
            async move {
                if matches!(req.uri().path(), "/health" | "/healthz") {
                    return next.run(req).await;
                }
                let bearer_ok = req
                    .headers()
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer "))
                    .map(|t| t == expected.as_str())
                    .unwrap_or(false);
                let query_ok = req
                    .uri()
                    .query()
                    .map(|q| {
                        q.split('&').any(|pair| {
                            pair.strip_prefix("token=") == Some(expected.as_str())
                        })
                    })
                    .unwrap_or(false);
                if bearer_ok || query_ok {
                    next.run(req).await
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "unauthorized: valid Bearer token or ?token= required" })),
                    )
                        .into_response()
                }
            }
        }));
    }

    router
}

fn api_err(e: NeroError) -> (StatusCode, Json<Value>) {
    let status = match &e {
        NeroError::TabNotFound(_) | NeroError::ContextNotFound(_) | NeroError::NodeNotFound(_) => {
            StatusCode::NOT_FOUND
        }
        NeroError::InvalidUrl(_) | NeroError::InvalidSelector(_) | NeroError::RefNotFound(_) => {
            StatusCode::BAD_REQUEST
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "error": e.to_string() })))
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "engine": "nero-browser", "version": "0.2.0", "js": "QuickJS-NG-ES2023" }))
}

async fn get_security_policy(State(st): State<AppState>) -> Json<Value> {
    Json(serde_json::to_value(st.fleet.security_policy()).unwrap())
}

async fn set_security_policy(
    State(st): State<AppState>,
    Json(policy): Json<SecurityPolicy>,
) -> Json<Value> {
    st.fleet.set_security_policy(policy.clone());
    Json(serde_json::to_value(policy).unwrap())
}

#[derive(Deserialize)]
struct SetProxyReq {
    url: Option<String>,
}

async fn set_proxy(
    State(st): State<AppState>,
    Json(req): Json<SetProxyReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    st.fleet.set_proxy(req.url.clone()).map_err(api_err)?;
    Ok(Json(json!({ "ok": true, "proxy": req.url })))
}

async fn save_profile(
    State(st): State<AppState>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    st.fleet.save_profile().map_err(api_err)?;
    Ok(Json(json!({ "saved": true })))
}

#[derive(Deserialize)]
struct InitScriptReq {
    source: String,
}

async fn add_init_script(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<InitScriptReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let ident = st.fleet.add_init_script(&id, req.source).map_err(api_err)?;
    Ok(Json(json!({ "identifier": ident })))
}

async fn pdf_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Response, (StatusCode, Json<Value>)> {
    let pdf = st.fleet.print_to_pdf(&id).map_err(api_err)?;
    Ok((StatusCode::OK, [(header::CONTENT_TYPE, "application/pdf")], pdf).into_response())
}

async fn frames_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let frames = st.fleet.child_frame_docs(&id).map_err(api_err)?;
    Ok(Json(json!({ "frames": frames })))
}

#[derive(Deserialize)]
struct WaitReq {
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    url_contains: Option<String>,
    #[serde(default = "default_wait_timeout")]
    timeout_ms: u64,
    #[serde(default = "default_wait_poll")]
    poll_ms: u64,
}
fn default_wait_timeout() -> u64 {
    5000
}
fn default_wait_poll() -> u64 {
    100
}

async fn wait_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<WaitReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let matched = st
        .fleet
        .wait_for(
            &id,
            req.selector.as_deref(),
            req.text.as_deref(),
            req.url_contains.as_deref(),
            req.timeout_ms,
            req.poll_ms,
        )
        .await
        .map_err(api_err)?;
    Ok(Json(json!({ "matched": matched })))
}

async fn network_response_body(
    State(st): State<AppState>,
    Path((id, req_id)): Path<(String, String)>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    match st.fleet.response_body(&id, &req_id).map_err(api_err)? {
        Some(stored) => {
            if stored.is_binary {
                Ok(Json(json!({
                    "body": base64::engine::general_purpose::STANDARD.encode(&stored.body),
                    "base64Encoded": true,
                    "mimeType": stored.mime_type
                })))
            } else {
                Ok(Json(json!({
                    "body": String::from_utf8_lossy(&stored.body),
                    "base64Encoded": false,
                    "mimeType": stored.mime_type
                })))
            }
        }
        None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("response body not found for {req_id}") })),
        )),
    }
}

async fn http_mcp(State(st): State<AppState>, Json(req): Json<McpRequest>) -> Json<Value> {
    match handle_mcp_request(&st.fleet, req).await {
        Some(resp) => Json(serde_json::to_value(resp).unwrap_or(Value::Null)),
        None => Json(json!({ "ok": true })),
    }
}

async fn memory_report(State(st): State<AppState>) -> Json<Value> {
    Json(serde_json::to_value(st.fleet.memory_report()).unwrap())
}

async fn prometheus_metrics(State(st): State<AppState>) -> Response {
    let r = st.fleet.memory_report();
    let live_js = st.fleet.live_js_session_count();
    let ws_active = st.fleet.ws_hub.active_count();
    let (ls_origins, idb_origins, cache_origins) = st.fleet.storage_origin_counts();
    let body = format!(
        "# TYPE nero_process_rss_bytes gauge\n\
         nero_process_rss_bytes {}\n\
         # TYPE nero_budget_bytes gauge\n\
         nero_budget_bytes {}\n\
         # TYPE nero_tabs_total gauge\n\
         nero_tabs_total {}\n\
         # TYPE nero_tabs_by_tier gauge\n\
         nero_tabs_by_tier{{tier=\"hot\"}} {}\n\
         nero_tabs_by_tier{{tier=\"warm\"}} {}\n\
         nero_tabs_by_tier{{tier=\"frozen\"}} {}\n\
         nero_tabs_by_tier{{tier=\"escalated\"}} {}\n\
         # TYPE nero_live_js_sessions gauge\n\
         nero_live_js_sessions {}\n\
         # TYPE nero_ws_connections gauge\n\
         nero_ws_connections {}\n\
         # TYPE nero_storage_origins gauge\n\
         nero_storage_origins{{kind=\"local\"}} {}\n\
         nero_storage_origins{{kind=\"indexed_db\"}} {}\n\
         nero_storage_origins{{kind=\"cache\"}} {}\n\
         # TYPE nero_avg_bytes_per_tab gauge\n\
         nero_avg_bytes_per_tab {}\n\
         # TYPE nero_interner_bytes_saved_total counter\n\
         nero_interner_bytes_saved_total {}\n",
        r.process_rss_bytes,
        r.budget_bytes,
        r.total_tabs,
        r.hot_tabs,
        r.warm_tabs,
        r.frozen_tabs,
        r.escalated_tabs,
        live_js,
        ws_active,
        ls_origins,
        idb_origins,
        cache_origins,
        r.avg_bytes_per_tab,
        r.interner.estimated_bytes_saved
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        body,
    )
        .into_response()
}

#[derive(Deserialize)]
struct FreezeIdleReq {
    #[serde(default = "default_keep")]
    keep_active: usize,
}
fn default_keep() -> usize {
    16
}

async fn freeze_idle(
    State(st): State<AppState>,
    req: Option<Json<FreezeIdleReq>>,
) -> Json<Value> {
    let keep = req.map(|Json(r)| r.keep_active).unwrap_or(0);
    let frozen = st.fleet.freeze_idle(keep);
    Json(json!({ "frozen": frozen, "memory": st.fleet.memory_report() }))
}

async fn list_contexts(State(st): State<AppState>) -> Json<Value> {
    Json(json!({ "contexts": st.fleet.list_contexts() }))
}

async fn create_context(State(st): State<AppState>) -> Json<Value> {
    let id = st.fleet.create_context(None);
    Json(json!({ "context_id": id }))
}

async fn dispose_context(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    st.fleet.dispose_context(&id).map_err(api_err)?;
    Ok(Json(json!({ "disposed": id })))
}

async fn list_tabs(State(st): State<AppState>) -> Json<Value> {
    let tabs = st.fleet.list_tabs();
    Json(json!({ "total": tabs.len(), "tabs": tabs }))
}

#[derive(Deserialize)]
struct CreateTabReq {
    url: Option<String>,
    html: Option<String>,
    context_id: Option<String>,
    #[serde(default)]
    freeze_immediately: bool,
}

async fn create_tab(
    State(st): State<AppState>,
    Json(req): Json<CreateTabReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let info = if let Some(html) = req.html {
        st.fleet
            .create_tab_with_html(
                req.url.as_deref().unwrap_or("about:blank"),
                &html,
                req.context_id.as_deref(),
                req.freeze_immediately,
            )
            .map_err(api_err)?
    } else {
        st.fleet
            .create_tab(req.url.as_deref(), req.context_id.as_deref())
            .await
            .map_err(api_err)?
    };
    Ok(Json(serde_json::to_value(info).unwrap()))
}

#[derive(Deserialize)]
struct BulkReq {
    tabs: Vec<BulkTabInput>,
}

async fn bulk_create_tabs(
    State(st): State<AppState>,
    Json(req): Json<BulkReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let created = st.fleet.bulk_create_tabs(req.tabs).await.map_err(api_err)?;
    Ok(Json(json!({
        "created": created.len(),
        "memory": st.fleet.memory_report(),
        "sample": created.iter().take(20).collect::<Vec<_>>()
    })))
}

async fn get_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let info = st.fleet.tab_info(&id).map_err(api_err)?;
    Ok(Json(serde_json::to_value(info).unwrap()))
}

async fn close_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    st.fleet.close_tab(&id).map_err(api_err)?;
    Ok(Json(json!({ "closed": id })))
}

async fn close_all_tabs(State(st): State<AppState>) -> Json<Value> {
    let closed = st.fleet.close_all_tabs();
    Json(json!({ "closed": closed }))
}

#[derive(Deserialize)]
struct NavigateReq {
    url: String,
}

async fn navigate_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NavigateReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let info = st.fleet.navigate(&id, &req.url).await.map_err(api_err)?;
    Ok(Json(serde_json::to_value(info).unwrap()))
}

#[derive(Deserialize)]
struct ContentReq {
    html: String,
}

async fn set_content(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ContentReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let info = st.fleet.set_document_content(&id, &req.html).map_err(api_err)?;
    Ok(Json(serde_json::to_value(info).unwrap()))
}

#[derive(Deserialize)]
struct SnapshotQuery {
    mode: Option<String>,
    max_chars: Option<usize>,
}

async fn snapshot_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<SnapshotQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mode = match q.mode.as_deref().unwrap_or("compact") {
        "interactive" => SnapshotMode::Interactive,
        "full" => SnapshotMode::Full,
        "markdown" => SnapshotMode::Markdown,
        "axtree" => SnapshotMode::AxTree,
        _ => SnapshotMode::Compact,
    };
    let snap = st
        .fleet
        .snapshot(&id, mode, q.max_chars.unwrap_or(24_000))
        .map_err(api_err)?;
    Ok(Json(serde_json::to_value(snap).unwrap()))
}

async fn axtree_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let nodes = st.fleet.ax_tree(&id).map_err(api_err)?;
    Ok(Json(json!({ "nodes": nodes })))
}

async fn extract_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let ext = st.fleet.extract(&id).map_err(api_err)?;
    Ok(Json(serde_json::to_value(ext).unwrap()))
}

async fn article_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let gate = st.fleet.check_gate(&id).map_err(api_err)?;
    let art = st.fleet.read_article(&id).map_err(api_err)?;
    Ok(Json(json!({ "gate": gate, "article": art })))
}

#[derive(Deserialize)]
struct BatchArticlesReq {
    urls: Vec<String>,
    #[serde(default = "default_conc")]
    concurrency: usize,
}
fn default_conc() -> usize {
    8
}

async fn batch_read_articles(
    State(st): State<AppState>,
    Json(req): Json<BatchArticlesReq>,
) -> Json<Value> {
    let items = st.fleet.batch_read_articles(req.urls, req.concurrency).await;
    Json(json!({ "count": items.len(), "articles": items }))
}

#[derive(Deserialize)]
struct ImageQuery {
    q: Option<String>,
}

async fn images_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<ImageQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let imgs = st.fleet.list_images(&id, q.q.as_deref()).map_err(api_err)?;
    Ok(Json(json!({ "count": imgs.len(), "images": imgs })))
}

#[derive(Deserialize)]
struct ViewImgQuery {
    raw: Option<u8>,
}

async fn view_tab_image(
    State(st): State<AppState>,
    Path((id, idx)): Path<(String, usize)>,
    Query(q): Query<ViewImgQuery>,
) -> std::result::Result<Response, (StatusCode, Json<Value>)> {
    let viewed = st
        .fleet
        .view_image(Some(&id), &idx.to_string(), true)
        .await
        .map_err(api_err)?;
    if q.raw == Some(1) {
        use base64::Engine;
        let bytes = viewed
            .base64
            .as_deref()
            .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
            .unwrap_or_default();
        return Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, viewed.meta.mime_type)],
            bytes,
        )
            .into_response());
    }
    Ok(Json(serde_json::to_value(viewed).unwrap()).into_response())
}

#[derive(Deserialize)]
struct ViewAnyImgReq {
    url: String,
    #[serde(default = "default_b64")]
    include_base64: bool,
}
fn default_b64() -> bool {
    true
}

async fn view_any_image(
    State(st): State<AppState>,
    Json(req): Json<ViewAnyImgReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let viewed = st
        .fleet
        .view_image(None, &req.url, req.include_base64)
        .await
        .map_err(api_err)?;
    Ok(Json(serde_json::to_value(viewed).unwrap()))
}

#[derive(Deserialize)]
struct SearchImgQuery {
    q: String,
    limit: Option<usize>,
    provider: Option<String>,
}

async fn search_images(
    State(st): State<AppState>,
    Query(q): Query<SearchImgQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let items = st
        .fleet
        .search_images(&q.q, q.limit.unwrap_or(10), q.provider.as_deref().unwrap_or("wikimedia"))
        .await
        .map_err(api_err)?;
    Ok(Json(json!({ "count": items.len(), "results": items })))
}

async fn gate_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let gate = st.fleet.check_gate(&id).map_err(api_err)?;
    Ok(Json(serde_json::to_value(gate).unwrap()))
}

#[derive(Deserialize)]
struct EvalReq {
    expression: String,
}

async fn eval_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<EvalReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .fleet
        .eval_js_async(&id, &req.expression, true)
        .await
        .map_err(api_err)?;
    Ok(Json(serde_json::to_value(res).unwrap()))
}

async fn act_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(action): Json<AgentAction>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st.fleet.act(&id, action).await.map_err(api_err)?;
    Ok(Json(serde_json::to_value(res).unwrap()))
}

#[derive(Deserialize)]
struct BatchActReq {
    actions: Vec<AgentAction>,
    #[serde(default = "default_stop_on_err")]
    stop_on_error: bool,
}
fn default_stop_on_err() -> bool {
    true
}

async fn batch_act_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<BatchActReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = st
        .fleet
        .batch_act(&id, req.actions, req.stop_on_error)
        .await
        .map_err(api_err)?;
    Ok(Json(serde_json::to_value(res).unwrap()))
}

async fn go_back_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let moved = st.fleet.go_back(&id).await.map_err(api_err)?;
    Ok(Json(json!({ "moved": moved.is_some(), "tab": moved })))
}

async fn go_forward_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let moved = st.fleet.go_forward(&id).await.map_err(api_err)?;
    Ok(Json(json!({ "moved": moved.is_some(), "tab": moved })))
}

#[derive(Deserialize)]
struct SearchWebQuery {
    q: String,
    limit: Option<usize>,
    provider: Option<String>,
    lang: Option<String>,
}

async fn search_web_route(
    State(st): State<AppState>,
    Query(q): Query<SearchWebQuery>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let items = st
        .fleet
        .search_web(
            &q.q,
            q.limit.unwrap_or(10),
            q.provider.as_deref().unwrap_or("wikipedia"),
            q.lang.as_deref(),
        )
        .await
        .map_err(api_err)?;
    Ok(Json(json!({ "count": items.len(), "results": items })))
}

#[derive(Deserialize)]
struct AddRuleReq {
    url_substring: String,
    #[serde(default = "default_rule_action")]
    action: String,
    status: Option<u16>,
    content_type: Option<String>,
    body: Option<String>,
}
fn default_rule_action() -> String {
    "block".into()
}

async fn list_network_rules(State(st): State<AppState>) -> Json<Value> {
    let rules = st.fleet.list_network_rules();
    Json(json!({ "count": rules.len(), "rules": rules }))
}

async fn add_network_rule(
    State(st): State<AppState>,
    Json(req): Json<AddRuleReq>,
) -> Json<Value> {
    let action = if req.action.eq_ignore_ascii_case("mock") {
        RuleAction::Mock {
            status: req.status.unwrap_or(200),
            content_type: req.content_type.unwrap_or_else(|| "text/plain".into()),
            body: req.body.unwrap_or_default(),
        }
    } else {
        RuleAction::Block
    };
    st.fleet.add_network_rule(ResourceRule {
        url_substring: req.url_substring,
        action,
    });
    let rules = st.fleet.list_network_rules();
    Json(json!({ "count": rules.len(), "rules": rules }))
}

async fn clear_network_rules(State(st): State<AppState>) -> Json<Value> {
    st.fleet.clear_network_rules();
    Json(json!({ "cleared": true }))
}

#[derive(Deserialize)]
struct ScreenshotQuery {
    format: Option<String>,
    full_page: Option<bool>,
}

async fn screenshot_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<ScreenshotQuery>,
) -> std::result::Result<Response, (StatusCode, Json<Value>)> {
    if q.format.as_deref() == Some("png") {
        let png = st
            .fleet
            .screenshot_png_opts(&id, q.full_page.unwrap_or(false))
            .map_err(api_err)?;
        Ok((StatusCode::OK, [(header::CONTENT_TYPE, "image/png")], png).into_response())
    } else {
        let svg = st.fleet.screenshot_svg(&id).map_err(api_err)?;
        Ok((StatusCode::OK, [(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response())
    }
}

async fn freeze_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    Ok(Json(serde_json::to_value(st.fleet.freeze_tab(&id).map_err(api_err)?).unwrap()))
}

async fn thaw_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    Ok(Json(serde_json::to_value(st.fleet.thaw_tab(&id).map_err(api_err)?).unwrap()))
}

async fn escalate_tab(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    Ok(Json(serde_json::to_value(st.fleet.escalate_tab(&id).await.map_err(api_err)?).unwrap()))
}

async fn network_log(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    Ok(Json(json!({ "entries": st.fleet.network_log(&id).map_err(api_err)? })))
}

async fn console_log(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    Ok(Json(json!({ "entries": st.fleet.console_log(&id).map_err(api_err)? })))
}

#[derive(Deserialize)]
struct StressReq {
    #[serde(default = "default_stress_count")]
    count: usize,
}
fn default_stress_count() -> usize {
    1000
}

async fn stress_spawn(
    State(st): State<AppState>,
    Json(req): Json<StressReq>,
) -> std::result::Result<Json<Value>, (StatusCode, Json<Value>)> {
    let count = req.count.clamp(1, 20_000);
    let started = std::time::Instant::now();
    for i in 0..count {
        let html = crate::bench::synthetic_realistic_page(i, 20);
        let url = format!("https://agent-fleet.nero.local/page/{i}");
        st.fleet
            .create_tab_with_html(&url, &html, None, i >= 64)
            .map_err(api_err)?;
    }
    st.fleet.enforce_memory_budget();
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(Json(json!({
        "spawned": count,
        "elapsed_ms": elapsed_ms,
        "tabs_per_sec": (count as f64) / (elapsed_ms / 1000.0).max(0.001),
        "memory": st.fleet.memory_report()
    })))
}

async fn dashboard() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

const DASHBOARD_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>Nero Browser — Hyper-Dense Agent Fleet</title>
<style>
  :root { --bg:#090d16; --card:#111827; --border:#1f2937; --fg:#f3f4f6; --muted:#9ca3af; --accent:#3b82f6; --green:#10b981; --amber:#f59e0b; --cyan:#06b6d4; }
  * { box-sizing:border-box; }
  body { margin:0; font-family: ui-sans-serif, system-ui, -apple-system, sans-serif; background:var(--bg); color:var(--fg); padding:24px; }
  .wrap { max-width:1200px; margin:0 auto; }
  header { display:flex; justify-content:space-between; align-items:center; flex-wrap:wrap; gap:12px; margin-bottom:24px; }
  h1 { margin:0; font-size:24px; letter-spacing:-0.02em; }
  .badge { background:#1e293b; border:1px solid var(--border); padding:6px 12px; border-radius:999px; font-size:12px; color:var(--cyan); }
  .grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(220px,1fr)); gap:16px; margin-bottom:20px; }
  .card { background:var(--card); border:1px solid var(--border); border-radius:12px; padding:18px; }
  .label { font-size:12px; color:var(--muted); text-transform:uppercase; letter-spacing:0.06em; }
  .val { font-size:28px; font-weight:700; margin-top:6px; }
  .sub { font-size:12px; color:var(--muted); margin-top:4px; }
  .bar { height:10px; background:#1f2937; border-radius:999px; overflow:hidden; margin-top:10px; }
  .bar-fill { height:100%; background:linear-gradient(90deg,var(--green),var(--accent)); transition:width .3s; }
  .controls { display:flex; gap:10px; flex-wrap:wrap; margin-bottom:20px; }
  button { background:var(--accent); color:#fff; border:none; border-radius:8px; padding:10px 16px; font-weight:600; cursor:pointer; }
  button.sec { background:#1f2937; }
  button.danger { background:#dc2626; }
  input { background:#0f172a; border:1px solid var(--border); color:#fff; border-radius:8px; padding:10px 12px; min-width:280px; }
  table { width:100%; border-collapse:collapse; font-size:13px; }
  th, td { text-align:left; padding:10px 12px; border-bottom:1px solid var(--border); }
  th { color:var(--muted); font-weight:600; }
  .pill { padding:2px 8px; border-radius:999px; font-size:11px; font-weight:600; text-transform:uppercase; }
  .hot { background:#7c2d12; color:#fdba74; }
  .warm { background:#713f12; color:#fde047; }
  .frozen { background:#0c4a6e; color:#7dd3fc; }
  pre { background:#020617; border:1px solid var(--border); border-radius:8px; padding:12px; overflow:auto; max-height:300px; font-size:12px; }
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <h1>Nero Browser Fleet</h1>
      <div class="sub">Hyper-dense Rust browser engine for AI agents &amp; bots &bull; CDP v1.3 + Native MCP</div>
    </div>
    <div class="badge" id="status">LIVE TELEMETRY</div>
  </header>

  <div class="grid">
    <div class="card">
      <div class="label">Process RSS / Budget</div>
      <div class="val" id="rss">-- MB</div>
      <div class="bar"><div class="bar-fill" id="rssBar" style="width:0%"></div></div>
      <div class="sub" id="budgetSub">Budget: Auto (adaptive soft ceiling)</div>
    </div>
    <div class="card">
      <div class="label">Open Tabs</div>
      <div class="val" id="tabsTotal">0</div>
      <div class="sub" id="tiers">Hot 0 &bull; Warm 0 &bull; Frozen 0</div>
    </div>
    <div class="card">
      <div class="label">Avg RAM / Tab</div>
      <div class="val" id="perTab">-- KB</div>
      <div class="sub" id="accounted">Accounted DOM: -- MB</div>
    </div>
    <div class="card">
      <div class="label">String Interner Saved</div>
      <div class="val" id="saved">-- MB</div>
      <div class="sub" id="uniqueStr">Unique symbols: 0</div>
    </div>
  </div>

  <div class="controls">
    <input id="urlInput" placeholder="https://example.com or about:nero" value="about:nero"/>
    <button onclick="openTab()">Open Tab</button>
    <button class="sec" onclick="stress(1000)">Spawn +1,000 Tabs</button>
    <button class="sec" onclick="freezeIdle()">Freeze Idle (LZ4)</button>
    <button class="danger" onclick="closeAll()">Close All</button>
  </div>

  <div class="card" style="margin-bottom:20px;">
    <div class="label" style="margin-bottom:10px;">Active Tabs (showing first 30)</div>
    <table>
      <thead><tr><th>Tab ID</th><th>Tier</th><th>URL</th><th>Nodes</th><th>Memory</th><th>Inspect</th></tr></thead>
      <tbody id="tabRows"></tbody>
    </table>
  </div>

  <div class="card">
    <div class="label" style="margin-bottom:8px;">Agent Snapshot Inspector</div>
    <pre id="snapBox">Click "Snapshot" on any tab to inspect its Chromium AXTree + @ref handles.</pre>
  </div>
</div>
<script>
async function refresh() {
  const m = await (await fetch('/v1/memory')).json();
  document.getElementById('rss').textContent = m.process_rss_mb.toFixed(1) + ' MB';
  document.getElementById('rssBar').style.width = Math.min(100, m.utilization_pct).toFixed(1) + '%';
  document.getElementById('budgetSub').textContent = `Budget: ${m.budget_mb.toFixed(0)} MB (${m.utilization_pct.toFixed(1)}% • ${m.pressure})`;
  document.getElementById('tabsTotal').textContent = m.total_tabs.toLocaleString();
  document.getElementById('tiers').textContent = `Hot ${m.hot_tabs} • Warm ${m.warm_tabs} • Frozen ${m.frozen_tabs}`;
  document.getElementById('perTab').textContent = (m.avg_bytes_per_tab / 1024).toFixed(1) + ' KB';
  document.getElementById('accounted').textContent = `Accounted DOM: ${(m.accounted_tab_bytes / 1048576).toFixed(2)} MB`;
  document.getElementById('saved').textContent = (m.interner.estimated_bytes_saved / 1048576).toFixed(2) + ' MB';
  document.getElementById('uniqueStr').textContent = `Unique symbols: ${m.interner.unique_strings.toLocaleString()}`;

  const t = await (await fetch('/v1/tabs')).json();
  const rows = t.tabs.slice(0, 30).map(tab => `
    <tr>
      <td><code>${tab.id}</code></td>
      <td><span class="pill ${tab.tier}">${tab.tier}</span></td>
      <td>${tab.url.slice(0, 56)}</td>
      <td>${tab.node_count}</td>
      <td>${(tab.memory_bytes / 1024).toFixed(1)} KB</td>
      <td><button class="sec" style="padding:4px 10px;font-size:12px;" onclick="inspect('${tab.id}')">Snapshot</button></td>
    </tr>`).join('');
  document.getElementById('tabRows').innerHTML = rows || '<tr><td colspan="6" style="color:#6b7280;">No open tabs yet.</td></tr>';
}
async function openTab() {
  const url = document.getElementById('urlInput').value.trim() || 'about:nero';
  await fetch('/v1/tabs', { method:'POST', headers:{'content-type':'application/json'}, body: JSON.stringify({url}) });
  refresh();
}
async function stress(n) {
  document.getElementById('status').textContent = `SPAWNING ${n} TABS...`;
  const r = await (await fetch('/v1/stress', { method:'POST', headers:{'content-type':'application/json'}, body: JSON.stringify({count:n}) })).json();
  document.getElementById('status').textContent = `SPAWNED ${r.spawned} IN ${r.elapsed_ms.toFixed(0)}ms (${Math.round(r.tabs_per_sec)} tabs/s)`;
  refresh();
}
async function freezeIdle() {
  await fetch('/v1/freeze-idle', { method:'POST', headers:{'content-type':'application/json'}, body: JSON.stringify({keep_active:8}) });
  refresh();
}
async function closeAll() {
  await fetch('/v1/tabs', { method:'DELETE' });
  refresh();
}
async function inspect(id) {
  const s = await (await fetch(`/v1/tabs/${id}/snapshot?mode=compact`)).json();
  document.getElementById('snapBox').textContent = s.text;
}
refresh();
setInterval(refresh, 3000);
</script>
</body>
</html>
"#;
