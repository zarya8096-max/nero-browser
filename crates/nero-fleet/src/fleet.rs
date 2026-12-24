use crate::bridge::ChromiumBridge;
use crate::events::{BrowserEvent, FetchInterceptorHub, StoredResponseBody};
use crate::tab::{
    is_js_script_type, origin_of, ActionResult, AgentAction, ChildFrameData, HistoryEntry, Tab,
    TabInfo, TabPayload, TabTier,
};
use nero_ax::{
    detect_access_gate, extract_article, extract_page_images, AXNode, AgentSnapshot, Article,
    GateReport, PageExtract, PageImage, SnapshotMode,
};
use nero_core::{
    BrowserProfile, MemoryBudget, MemoryPressure, MemoryReport, NeroError, Result, SystemMemory,
};
use nero_dom::{parse_html, NodeId, NodeKind};
use nero_js::{
    ConsoleEntry, EvalResult, JsHostState, JsNetHandler, JsNetRequest, JsNetResponse, JsOptions,
    JsRuntime, LiveJsInit, LiveJsSession, ScriptEntry,
};
use nero_layout::BoxModel;
use nero_net::{
    fetch_image_for_view, search_web, search_web_images, BoundedImageCache, Cookie, CookieJar,
    FetchRequest, HttpClient, ImageSearchResult, NetworkEntry, PersistedProfile, ProfileStore,
    ProxyConfig, ResourceRule, ResourceType, SecurityPolicy, ViewedImage, WebSearchResult, WsHub,
};
use nero_style::{query_selector, query_selector_all, SharedStylesheetCache, Stylesheet};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, Semaphore};
use url::Url;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchActResult {
    pub ok: bool,
    pub results: Vec<ActionResult>,
    pub tab: TabInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchArticleResult {
    pub url: String,
    pub ok: bool,
    pub elapsed_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub article: Option<Article>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate: Option<GateReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FleetConfig {
    pub budget: MemoryBudget,
    pub default_profile: BrowserProfile,
    pub run_inline_scripts: bool,
    pub load_external_resources: bool,
    pub max_external_scripts: usize,
    pub max_external_stylesheets: usize,
    pub max_iframes: usize,
    pub js_options: JsOptions,
    pub max_live_js_sessions: usize,
    pub profile_dir: Option<std::path::PathBuf>,
    pub security_policy: SecurityPolicy,
    pub proxy_url: Option<String>,
    pub chromium_bridge_ws: Option<String>,
}

impl Default for FleetConfig {
    fn default() -> Self {
        Self {
            budget: MemoryBudget::default(),
            default_profile: BrowserProfile::default(),
            run_inline_scripts: true,
            load_external_resources: true,
            max_external_scripts: 48,
            max_external_stylesheets: 32,
            max_iframes: 8,
            js_options: JsOptions::default(),
            max_live_js_sessions: 48,
            profile_dir: None,
            security_policy: SecurityPolicy::default(),
            proxy_url: None,
            chromium_bridge_ws: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkTabInput {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub context_id: Option<String>,
    #[serde(default)]
    pub freeze_immediately: bool,
}

pub struct BrowserContext {
    pub id: String,
    pub cookies: Arc<CookieJar>,
    pub origin_storage: RwLock<HashMap<String, HashMap<String, String>>>,
    pub origin_idb: RwLock<HashMap<String, HashMap<String, serde_json::Value>>>,
    pub origin_caches: RwLock<HashMap<String, HashMap<String, serde_json::Value>>>,
    pub profile: RwLock<BrowserProfile>,
    pub extra_headers: RwLock<Vec<(String, String)>>,
}

impl BrowserContext {
    pub fn new(id: String, profile: BrowserProfile) -> Self {
        Self {
            id,
            cookies: Arc::new(CookieJar::new()),
            origin_storage: RwLock::new(HashMap::new()),
            origin_idb: RwLock::new(HashMap::new()),
            origin_caches: RwLock::new(HashMap::new()),
            profile: RwLock::new(profile),
            extra_headers: RwLock::new(Vec::new()),
        }
    }

    pub fn get_origin_storage(&self, origin: &str) -> HashMap<String, String> {
        if origin.is_empty() {
            return HashMap::new();
        }
        self.origin_storage
            .read()
            .get(origin)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_origin_storage(&self, origin: &str, data: HashMap<String, String>) {
        if origin.is_empty() {
            return;
        }
        if data.is_empty() {
            self.origin_storage.write().remove(origin);
        } else {
            self.origin_storage.write().insert(origin.to_string(), data);
        }
    }

    pub fn get_origin_idb(&self, origin: &str) -> HashMap<String, serde_json::Value> {
        if origin.is_empty() {
            return HashMap::new();
        }
        self.origin_idb
            .read()
            .get(origin)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_origin_idb(&self, origin: &str, data: HashMap<String, serde_json::Value>) {
        if origin.is_empty() {
            return;
        }
        if data.is_empty() {
            self.origin_idb.write().remove(origin);
        } else {
            self.origin_idb.write().insert(origin.to_string(), data);
        }
    }

    pub fn get_origin_caches(&self, origin: &str) -> HashMap<String, serde_json::Value> {
        if origin.is_empty() {
            return HashMap::new();
        }
        self.origin_caches
            .read()
            .get(origin)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_origin_caches(&self, origin: &str, data: HashMap<String, serde_json::Value>) {
        if origin.is_empty() {
            return;
        }
        if data.is_empty() {
            self.origin_caches.write().remove(origin);
        } else {
            self.origin_caches.write().insert(origin.to_string(), data);
        }
    }
}

/// Hyper-dense multi-thousand-tab Browser Fleet Manager with automatic 3-tier memory lifecycle
/// (Hot → Warm → LZ4 Frozen) and hard RAM budget enforcement strictly under 1 GB.
pub struct BrowserFleet {
    pub config: RwLock<FleetConfig>,
    pub http: Arc<HttpClient>,
    pub ws_hub: Arc<WsHub>,
    pub image_cache: Arc<BoundedImageCache>,
    pub bridge: Option<Arc<ChromiumBridge>>,
    pub events: broadcast::Sender<BrowserEvent>,
    pub fetch_hub: Arc<FetchInterceptorHub>,
    contexts: RwLock<HashMap<String, Arc<BrowserContext>>>,
    tabs: RwLock<HashMap<String, Arc<Mutex<Tab>>>>,
    clock: AtomicU64,
    req_counter: AtomicU64,
}

impl BrowserFleet {
    pub fn new(config: FleetConfig) -> Arc<Self> {
        let default_ctx = Arc::new(BrowserContext::new(
            "default".into(),
            config.default_profile.clone(),
        ));
        if let Some(dir) = &config.profile_dir {
            if let Ok(loaded) = ProfileStore::new(dir).load() {
                default_ctx.cookies.import_all(loaded.cookies);
                *default_ctx.origin_storage.write() = loaded.local_storage;
                *default_ctx.origin_idb.write() = loaded.indexed_db;
                *default_ctx.origin_caches.write() = loaded.cache_storage;
            }
        }
        let mut contexts = HashMap::new();
        contexts.insert("default".into(), default_ctx);

        let bridge = config
            .chromium_bridge_ws
            .as_ref()
            .map(|ws| Arc::new(ChromiumBridge::new(ws.clone())));

        let (events, _) = broadcast::channel(512);
        let fetch_hub = Arc::new(FetchInterceptorHub::new(events.clone()));
        let http = Arc::new(HttpClient::new());
        http.set_security_policy(config.security_policy.clone());
        if let Some(p) = config.proxy_url.as_deref() {
            if let Ok(parsed) = ProxyConfig::parse(p) {
                http.set_proxy(Some(parsed));
            }
        }
        http.set_interceptor(Some(Arc::clone(&fetch_hub) as Arc<dyn nero_net::RequestInterceptor>));

        Arc::new(Self {
            config: RwLock::new(config),
            http,
            ws_hub: Arc::new(WsHub::new()),
            image_cache: Arc::new(BoundedImageCache::default()),
            bridge,
            events,
            fetch_hub,
            contexts: RwLock::new(contexts),
            tabs: RwLock::new(HashMap::with_capacity(2048)),
            clock: AtomicU64::new(1),
            req_counter: AtomicU64::new(1),
        })
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<BrowserEvent> {
        self.events.subscribe()
    }

    fn next_req_id(&self) -> String {
        format!("req-{}", self.req_counter.fetch_add(1, Ordering::Relaxed))
    }

    fn emit(&self, ev: BrowserEvent) {
        let _ = self.events.send(ev);
    }

    #[inline]
    fn tick_seq(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed)
    }

    pub fn create_context(&self, profile: Option<BrowserProfile>) -> String {
        let id = format!("ctx-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let prof = profile.unwrap_or_else(|| self.config.read().default_profile.clone());
        self.contexts
            .write()
            .insert(id.clone(), Arc::new(BrowserContext::new(id.clone(), prof)));
        id
    }

    pub fn dispose_context(&self, context_id: &str) -> Result<()> {
        if context_id == "default" {
            return Err(NeroError::ContextNotFound("cannot dispose default context".into()));
        }
        self.contexts
            .write()
            .remove(context_id)
            .ok_or_else(|| NeroError::ContextNotFound(context_id.to_string()))?;
        let to_remove: Vec<String> = self
            .tabs
            .read()
            .iter()
            .filter(|(_, t)| t.lock().context_id == context_id)
            .map(|(k, _)| k.clone())
            .collect();
        let mut tabs = self.tabs.write();
        for id in to_remove {
            tabs.remove(&id);
        }
        Ok(())
    }

    pub fn get_context(&self, context_id: &str) -> Result<Arc<BrowserContext>> {
        self.contexts
            .read()
            .get(context_id)
            .cloned()
            .ok_or_else(|| NeroError::ContextNotFound(context_id.to_string()))
    }

    pub fn list_contexts(&self) -> Vec<String> {
        self.contexts.read().keys().cloned().collect()
    }

    fn get_tab(&self, tab_id: &str) -> Result<Arc<Mutex<Tab>>> {
        self.tabs
            .read()
            .get(tab_id)
            .cloned()
            .ok_or_else(|| NeroError::TabNotFound(tab_id.to_string()))
    }

    pub async fn create_tab(&self, url: Option<&str>, context_id: Option<&str>) -> Result<TabInfo> {
        let ctx_id = context_id.unwrap_or("default").to_string();
        let _ = self.get_context(&ctx_id)?;
        let tab_id = format!("tab-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let seq = self.tick_seq();
        let tab = Arc::new(Mutex::new(Tab::new(tab_id.clone(), ctx_id.clone(), seq)));
        self.tabs.write().insert(tab_id.clone(), Arc::clone(&tab));
        self.emit(BrowserEvent::TargetCreated {
            tab_id: tab_id.clone(),
            url: url.unwrap_or("about:blank").into(),
            context_id: ctx_id,
        });

        if let Some(u) = url {
            if !u.is_empty() && u != "about:blank" {
                self.navigate(&tab_id, u).await?;
            }
        }
        self.enforce_memory_budget();
        let info = tab.lock().info();
        Ok(info)
    }

    pub fn create_tab_with_html(
        &self,
        url: &str,
        html: &str,
        context_id: Option<&str>,
        freeze_immediately: bool,
    ) -> Result<TabInfo> {
        let ctx_id = context_id.unwrap_or("default").to_string();
        let ctx = self.get_context(&ctx_id)?;
        let tab_id = format!("tab-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let seq = self.tick_seq();
        let run_js = self.config.read().run_inline_scripts;
        let profile = ctx.profile.read().clone();

        let mut tab = Tab::new(tab_id.clone(), ctx_id, seq);
        tab.load_html(
            url.to_string(),
            html,
            Vec::new(),
            true,
            run_js,
            &profile,
            &ctx.cookies,
        );
        if freeze_immediately {
            tab.freeze();
        }
        let info = tab.info();
        self.tabs.write().insert(tab_id, Arc::new(Mutex::new(tab)));
        if !freeze_immediately || seq.is_multiple_of(128) {
            self.enforce_memory_budget();
        }
        Ok(info)
    }

    /// Creates hundreds or thousands of tabs with instant tiering to stay well under RAM budget.
    pub async fn bulk_create_tabs(&self, specs: Vec<BulkTabInput>) -> Result<Vec<TabInfo>> {
        let mut results = Vec::with_capacity(specs.len());
        let budget = self.config.read().budget;
        let auto_freeze_threshold = budget.max_warm_tabs;

        for (idx, spec) in specs.into_iter().enumerate() {
            let url = spec.url.as_deref().unwrap_or("about:blank");
            if let Some(html) = spec.html {
                let is_heavy = html.len() > 128 * 1024;
                let freeze = spec.freeze_immediately || idx >= auto_freeze_threshold || (is_heavy && idx >= 4);
                let info =
                    self.create_tab_with_html(url, &html, spec.context_id.as_deref(), freeze)?;
                results.push(info);
            } else {
                let info = self.create_tab(Some(url), spec.context_id.as_deref()).await?;
                if spec.freeze_immediately || idx >= auto_freeze_threshold {
                    let _ = self.freeze_tab(&info.id);
                }
                results.push(self.tab_info(&info.id)?);
            }
        }
        self.enforce_memory_budget();
        Ok(results)
    }

    pub fn close_tab(&self, tab_id: &str) -> Result<()> {
        self.tabs
            .write()
            .remove(tab_id)
            .ok_or_else(|| NeroError::TabNotFound(tab_id.to_string()))?;
        self.emit(BrowserEvent::TargetDestroyed {
            tab_id: tab_id.to_string(),
        });
        Ok(())
    }

    pub fn close_all_tabs(&self) -> usize {
        let mut tabs = self.tabs.write();
        let n = tabs.len();
        tabs.clear();
        n
    }

    pub fn tab_info(&self, tab_id: &str) -> Result<TabInfo> {
        Ok(self.get_tab(tab_id)?.lock().info())
    }

    pub fn list_tabs(&self) -> Vec<TabInfo> {
        let tabs: Vec<Arc<Mutex<Tab>>> = self.tabs.read().values().cloned().collect();
        tabs.into_iter().map(|t| t.lock().info()).collect()
    }

    pub async fn navigate(&self, tab_id: &str, url: &str) -> Result<TabInfo> {
        self.navigate_internal(tab_id, FetchRequest::get(url), true).await
    }

    pub async fn navigate_with_request(&self, tab_id: &str, req: FetchRequest) -> Result<TabInfo> {
        self.navigate_internal(tab_id, req, true).await
    }

    async fn navigate_internal(
        &self,
        tab_id: &str,
        req: FetchRequest,
        push_history: bool,
    ) -> Result<TabInfo> {
        let req_method = req.method.clone();
        let tab_arc = self.get_tab(tab_id)?;
        let (ctx_id, tab_extra, profile_override, init_scripts) = {
            let t = tab_arc.lock();
            (
                t.context_id.clone(),
                t.extra_headers.clone(),
                t.profile_override.clone(),
                t.init_scripts.iter().map(|(_, s)| s.clone()).collect::<Vec<_>>(),
            )
        };
        let ctx = self.get_context(&ctx_id)?;
        let profile = profile_override.unwrap_or_else(|| ctx.profile.read().clone());
        let mut headers = ctx.extra_headers.read().clone();
        headers.extend(tab_extra);

        self.emit(BrowserEvent::PageFrameStartedLoading {
            tab_id: tab_id.to_string(),
        });

        let doc_req_id = self.next_req_id();
        self.emit(BrowserEvent::NetworkRequestWillBeSent {
            tab_id: tab_id.to_string(),
            request_id: doc_req_id.clone(),
            url: req.url.clone(),
            method: req_method.clone(),
            headers: req.headers.iter().cloned().collect(),
            resource_type: ResourceType::Document.as_cdp_str().into(),
        });

        let mut resp = match self.http.fetch(&req, &profile, &ctx.cookies, &headers).await {
            Ok(r) => r,
            Err(e) => {
                self.emit(BrowserEvent::NetworkLoadingFailed {
                    tab_id: tab_id.to_string(),
                    request_id: doc_req_id,
                    error_text: e.to_string(),
                    resource_type: ResourceType::Document.as_cdp_str().into(),
                });
                return Err(e);
            }
        };

        // Follow instant `<meta http-equiv="refresh" content="0;url=...">` redirects like Chromium
        for _ in 0..3 {
            let html_probe = resp.text();
            if let Some(next_href) = detect_meta_refresh(&html_probe) {
                if let Ok(base) = Url::parse(&resp.final_url) {
                    if let Ok(resolved) = base.join(&next_href) {
                        if resolved.as_str() != resp.final_url {
                            let next_req = FetchRequest::get(resolved.as_str());
                            if let Ok(next_resp) = self
                                .http
                                .fetch(&next_req, &profile, &ctx.cookies, &headers)
                                .await
                            {
                                resp = next_resp;
                                continue;
                            }
                        }
                    }
                }
            }
            break;
        }

        let resp_hdr_map: HashMap<String, String> = resp.headers.iter().cloned().collect();
        self.emit(BrowserEvent::NetworkResponseReceived {
            tab_id: tab_id.to_string(),
            request_id: doc_req_id.clone(),
            url: resp.final_url.clone(),
            status: resp.status,
            mime_type: resp.content_type.clone(),
            protocol: resp.protocol.clone(),
            remote_ip: resp.remote_ip.clone(),
            headers: resp_hdr_map.clone(),
            resource_type: ResourceType::Document.as_cdp_str().into(),
        });
        self.emit(BrowserEvent::NetworkLoadingFinished {
            tab_id: tab_id.to_string(),
            request_id: doc_req_id.clone(),
            encoded_bytes: resp.body.len(),
        });

        let html = resp.text();
        let net_entry = NetworkEntry {
            request_id: doc_req_id.clone(),
            url: resp.final_url.clone(),
            method: req_method,
            status: resp.status,
            mime_type: resp.content_type.clone(),
            timing_ms: resp.timing_ms,
            encoded_bytes: resp.body.len(),
            from_cache: resp.from_cache,
            resource_type: ResourceType::Document.as_cdp_str().into(),
            protocol: resp.protocol.clone(),
            remote_ip: resp.remote_ip.clone(),
            headers: HashMap::new(),
            response_headers: resp_hdr_map,
        };

        let cfg = self.config.read().clone();
        let base_url = Url::parse(&resp.final_url).ok();

        // Parse document WITHOUT running inline scripts yet so external CSS + external JS load first
        let mut doc = parse_html(&html);
        doc.shrink_to_fit();

        let mut external_sheets: Vec<Arc<Stylesheet>> = Vec::new();
        let mut sub_net_entries: Vec<(NetworkEntry, StoredResponseBody)> = Vec::new();
        let mut ordered_scripts: Vec<ScriptEntry> = Vec::new();
        let mut child_frames: Vec<(String, String)> = Vec::new();
        let mut child_frame_docs: Vec<ChildFrameData> = Vec::new();

        if cfg.load_external_resources {
            if let Some(ref base) = base_url {
                // 1. Collect inline `<style>` @imports + `<link rel="stylesheet" href="...">`
                let mut css_urls: Vec<String> = Vec::new();
                for id in doc.descendants(doc.root()) {
                    let n = doc.node(id);
                    if n.kind != NodeKind::Element {
                        continue;
                    }
                    if n.tag == nero_core::sym::LINK {
                        let rel = doc.get_attr_str(id, "rel").unwrap_or("").to_ascii_lowercase();
                        if rel.split_ascii_whitespace().any(|t| t == "stylesheet") {
                            if let Some(href) = doc.get_attr(id, nero_core::sym::HREF) {
                                if let Ok(abs) = base.join(href) {
                                    if matches!(abs.scheme(), "http" | "https")
                                        && !css_urls.contains(&abs.to_string())
                                    {
                                        css_urls.push(abs.to_string());
                                    }
                                }
                            }
                        }
                    } else if n.tag == nero_core::sym::STYLE {
                        let inline_css = doc.text_content(id);
                        let parsed = Stylesheet::parse(&inline_css);
                        for imp in parsed.imports {
                            if let Ok(abs) = base.join(&imp) {
                                if matches!(abs.scheme(), "http" | "https")
                                    && !css_urls.contains(&abs.to_string())
                                {
                                    css_urls.push(abs.to_string());
                                }
                            }
                        }
                    } else if n.tag == nero_core::sym::IFRAME && child_frames.len() < cfg.max_iframes {
                        if let Some(srcdoc) = doc.get_attr_str(id, "srcdoc") {
                            let fid = format!("frame-{}", child_frames.len() + 1);
                            let ftitle = parse_html(srcdoc).title();
                            let furl = "about:srcdoc".to_string();
                            child_frames.push((fid.clone(), furl.clone()));
                            child_frame_docs.push(ChildFrameData {
                                id: fid,
                                url: furl,
                                origin: origin_of(&resp.final_url),
                                title: ftitle,
                                html: srcdoc.chars().take(65536).collect(),
                            });
                        } else if let Some(src) = doc.get_attr(id, nero_core::sym::SRC) {
                            if let Ok(abs) = base.join(src) {
                                if matches!(abs.scheme(), "http" | "https") {
                                    child_frames.push((
                                        format!("frame-{}", child_frames.len() + 1),
                                        abs.to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
                css_urls.truncate(cfg.max_external_stylesheets);

                // Fetch stylesheets concurrently
                if !css_urls.is_empty() {
                    let fetched_css = self
                        .fetch_subresources(
                            tab_id,
                            css_urls,
                            ResourceType::Stylesheet,
                            &profile,
                            &ctx.cookies,
                            &headers,
                        )
                        .await;
                    for (entry, body, text) in fetched_css {
                        let sheet = SharedStylesheetCache::global().get_or_parse(&text);
                        external_sheets.push(sheet);
                        sub_net_entries.push((entry, body));
                    }
                }

                // Fetch child `<iframe>` HTML documents concurrently (SSRF-checked)
                let iframe_urls: Vec<String> = child_frames
                    .iter()
                    .filter(|(_, u)| u.starts_with("http://") || u.starts_with("https://"))
                    .map(|(_, u)| u.clone())
                    .collect();
                if !iframe_urls.is_empty() {
                    let fetched_frames = self
                        .fetch_subresources(
                            tab_id,
                            iframe_urls,
                            ResourceType::Document,
                            &profile,
                            &ctx.cookies,
                            &headers,
                        )
                        .await;
                    for (entry, body, text) in fetched_frames {
                        let fid = child_frames
                            .iter()
                            .find(|(_, u)| u == &entry.url)
                            .map(|(id, _)| id.clone())
                            .unwrap_or_else(|| format!("frame-{}", child_frame_docs.len() + 1));
                        let ftitle = parse_html(&text).title();
                        let safe_html = if text.len() <= 128 * 1024 {
                            text
                        } else {
                            String::new()
                        };
                        child_frame_docs.push(ChildFrameData {
                            id: fid,
                            origin: origin_of(&entry.url),
                            url: entry.url.clone(),
                            title: ftitle,
                            html: safe_html,
                        });
                        sub_net_entries.push((entry, body));
                    }
                }

                // 2. Collect `<script>` tags in document order (normal inline/external, then `defer`, then `type="module"`)
                if cfg.run_inline_scripts {
                    #[derive(Clone)]
                    enum ScriptSlot {
                        Inline { code: String, origin: String, is_module: bool },
                        External { url: String, is_module: bool },
                    }
                    let mut normal_slots: Vec<ScriptSlot> = Vec::new();
                    let mut defer_slots: Vec<ScriptSlot> = Vec::new();
                    let mut module_slots: Vec<ScriptSlot> = Vec::new();
                    let mut ext_urls: Vec<String> = Vec::new();
                    let mut inline_idx = 0usize;

                    for id in doc.descendants(doc.root()) {
                        let n = doc.node(id);
                        if n.kind != NodeKind::Element || n.tag != nero_core::sym::SCRIPT {
                            continue;
                        }
                        let ty = doc.get_attr(id, nero_core::sym::TYPE);
                        if !is_js_script_type(ty) {
                            continue;
                        }
                        let is_module = ty
                            .map(|t| t.trim().eq_ignore_ascii_case("module"))
                            .unwrap_or(false);
                        if let Some(src) = doc.get_attr(id, nero_core::sym::SRC) {
                            if ext_urls.len() >= cfg.max_external_scripts {
                                continue;
                            }
                            if let Ok(abs) = base.join(src) {
                                if matches!(abs.scheme(), "http" | "https") {
                                    let s = abs.to_string();
                                    let is_defer = doc.has_attr(id, nero_core::intern_lower("defer"));
                                    ext_urls.push(s.clone());
                                    let slot = ScriptSlot::External { url: s, is_module };
                                    if is_module {
                                        module_slots.push(slot);
                                    } else if is_defer {
                                        defer_slots.push(slot);
                                    } else {
                                        normal_slots.push(slot);
                                    }
                                }
                            }
                        } else {
                            let code = doc.text_content(id);
                            if !code.trim().is_empty() && code.len() <= 256 * 1024 {
                                let slot = ScriptSlot::Inline {
                                    code,
                                    origin: if is_module {
                                        format!("inline-module#{inline_idx}")
                                    } else {
                                        format!("inline-script#{inline_idx}")
                                    },
                                    is_module,
                                };
                                inline_idx += 1;
                                if is_module {
                                    module_slots.push(slot);
                                } else {
                                    normal_slots.push(slot);
                                }
                            }
                        }
                    }

                    let mut ext_map: HashMap<String, String> = HashMap::new();
                    if !ext_urls.is_empty() {
                        let fetched_js = self
                            .fetch_subresources(
                                tab_id,
                                ext_urls,
                                ResourceType::Script,
                                &profile,
                                &ctx.cookies,
                                &headers,
                            )
                            .await;
                        for (entry, body, text) in fetched_js {
                            if entry.status < 400 && text.len() <= 1024 * 1024 {
                                ext_map.insert(entry.url.clone(), text);
                            }
                            sub_net_entries.push((entry, body));
                        }
                    }

                    for slot in normal_slots
                        .into_iter()
                        .chain(defer_slots)
                        .chain(module_slots)
                    {
                        match slot {
                            ScriptSlot::Inline { code, origin, is_module } => {
                                ordered_scripts.push(ScriptEntry {
                                    source: code,
                                    origin,
                                    is_module,
                                });
                            }
                            ScriptSlot::External { url: u, is_module } => {
                                if let Some(code) = ext_map.get(&u) {
                                    ordered_scripts.push(ScriptEntry {
                                        source: code.clone(),
                                        origin: u,
                                        is_module,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        } else if cfg.run_inline_scripts {
            ordered_scripts = crate::tab::collect_inline_scripts(&doc);
        }

        // 3. Execute init scripts + all ordered inline/external scripts + DOMContentLoaded + load
        //    inside `spawn_blocking` with a live `FleetJsNetHandler` so `fetch()`/`XHR` work on
        //    both `current_thread` and `multi_thread` Tokio runtimes!
        let mut final_url = resp.final_url.clone();
        let mut new_console = Vec::new();
        let mut new_dialogs = Vec::new();
        let mut new_exceptions = Vec::new();
        let mut js_set_cookies = Vec::new();
        let mut js_nav_entries = Vec::new();

        let origin_key = origin_of(&resp.final_url);
        let (mut ls, mut ss, history_urls, history_index, sx, sy, tab_bindings) = {
            let t = tab_arc.lock();
            let shared_ls = if !origin_key.is_empty() {
                ctx.get_origin_storage(&origin_key)
            } else {
                t.local_storage.clone()
            };
            (
                shared_ls,
                t.session_storage.clone(),
                t.history.iter().map(|h| h.url.clone()).collect::<Vec<_>>(),
                t.history_index,
                t.scroll_x,
                t.scroll_y,
                t.js_bindings.clone(),
            )
        };

        let mut updated_sx = sx;
        let mut updated_sy = sy;
        let mut new_live_js: Option<LiveJsSession> = None;
        let mut new_bindings: Vec<(String, String)> = Vec::new();

        if cfg.run_inline_scripts && (!ordered_scripts.is_empty() || !init_scripts.is_empty()) {
            let cookies_hdr = Url::parse(&final_url)
                .map(|u| ctx.cookies.cookie_header_for(&u, false))
                .unwrap_or_default();
            let net_log_buf: Arc<Mutex<Vec<(NetworkEntry, StoredResponseBody)>>> =
                Arc::new(Mutex::new(Vec::new()));
            let handler = Arc::new(FleetJsNetHandler {
                handle: tokio::runtime::Handle::current(),
                http: Arc::clone(&self.http),
                ws_hub: Arc::clone(&self.ws_hub),
                security_policy: cfg.security_policy.clone(),
                profile: profile.clone(),
                cookies: Arc::clone(&ctx.cookies),
                extra_headers: headers.clone(),
                events: self.events.clone(),
                tab_id: tab_id.to_string(),
                req_counter: Arc::new(std::sync::atomic::AtomicU64::new(
                    self.req_counter.fetch_add(100, Ordering::Relaxed),
                )),
                recorded: Arc::clone(&net_log_buf),
            });
            let sheets_for_js = external_sheets.clone();
            let js_opts = cfg.js_options.clone();
            let prof_for_js = profile.clone();
            if cfg.max_live_js_sessions > 0 {
                self.evict_excess_js_sessions(cfg.max_live_js_sessions.saturating_sub(1));
                let doc_clone = doc.clone();
                let url_clone = final_url.clone();
                let ls_clone = ls.clone();
                let ss_clone = ss.clone();
                let idb_init = ctx.get_origin_idb(&origin_key);
                let cache_init = ctx.get_origin_caches(&origin_key);
                let frames_init: Vec<serde_json::Value> = child_frame_docs
                    .iter()
                    .map(|f| {
                        serde_json::json!({
                            "id": f.id,
                            "url": f.url,
                            "origin": f.origin,
                            "title": f.title,
                            "html": f.html,
                        })
                    })
                    .collect();
                let run_res = tokio::task::spawn_blocking(move || {
                    let sess = LiveJsSession::spawn(LiveJsInit {
                        doc: doc_clone,
                        url: url_clone,
                        profile: prof_for_js,
                        local_storage: ls_clone,
                        session_storage: ss_clone,
                        idb_store: idb_init,
                        cache_store: cache_init,
                        frames: frames_init,
                        cookies_header: cookies_hdr,
                        external_sheets: sheets_for_js,
                        net_handler: Some(handler.clone()),
                        options: js_opts,
                        scroll_x: sx,
                        scroll_y: sy,
                        history_urls,
                        history_index,
                    })?;
                    for bname in &tab_bindings {
                        sess.add_binding(bname);
                    }
                    let (excs, delta) = sess.run_scripts(
                        init_scripts,
                        ordered_scripts,
                        true,
                        None,
                        Some(handler),
                    )?;
                    Ok::<_, String>((sess, excs, delta))
                })
                .await
                .map_err(|e| NeroError::JavaScript(format!("js task join error: {e}")))?;
                match run_res {
                    Ok((sess, excs, delta)) => {
                        if let Some(d) = delta.doc {
                            doc = d;
                        }
                        final_url = delta.url;
                        if let Some(nls) = delta.local_storage {
                            ls = nls;
                        }
                        if let Some(nss) = delta.session_storage {
                            ss = nss;
                        }
                        if let Some(idb) = delta.idb_data {
                            ctx.set_origin_idb(&origin_of(&final_url), idb);
                        }
                        if let Some(cs) = delta.cache_data {
                            ctx.set_origin_caches(&origin_of(&final_url), cs);
                        }
                        js_set_cookies = delta.set_cookies;
                        updated_sx = delta.scroll_x;
                        updated_sy = delta.scroll_y;
                        new_console = delta.console;
                        new_dialogs = delta.dialogs;
                        new_exceptions = excs;
                        new_bindings = delta.bindings;
                        new_live_js = Some(sess);
                    }
                    Err(err) => {
                        new_exceptions.push(err);
                    }
                }
            } else {
                let run_res = tokio::task::spawn_blocking(move || {
                    let mut host = JsHostState {
                        doc: &mut doc,
                        url: &mut final_url,
                        profile: &prof_for_js,
                        local_storage: &mut ls,
                        session_storage: &mut ss,
                        cookies_header: cookies_hdr,
                        set_cookies: Vec::new(),
                        console: Vec::new(),
                        navigated_to: None,
                        dialogs: Vec::new(),
                        external_sheets: sheets_for_js,
                        net_handler: Some(handler),
                        options: js_opts,
                        scroll_x: sx,
                        scroll_y: sy,
                        history_urls,
                        history_index,
                    };
                    let report = JsRuntime::run_scripts(&mut host, &init_scripts, &ordered_scripts, true);
                    let set_c = std::mem::take(&mut host.set_cookies);
                    let out_sx = host.scroll_x;
                    let out_sy = host.scroll_y;
                    (doc, final_url, ls, ss, set_c, out_sx, out_sy, report)
                })
                .await
                .map_err(|e| NeroError::JavaScript(format!("js task join error: {e}")))?;

                doc = run_res.0;
                final_url = run_res.1;
                ls = run_res.2;
                ss = run_res.3;
                js_set_cookies = run_res.4;
                updated_sx = run_res.5;
                updated_sy = run_res.6;
                let report = run_res.7;
                new_console = report.console;
                new_dialogs = report.dialogs;
                new_exceptions = report.exceptions;
                new_bindings = report.bindings;
            }
            js_nav_entries = std::mem::take(&mut *net_log_buf.lock());
        }

        if let Ok(parsed_url) = Url::parse(&final_url) {
            for sc in &js_set_cookies {
                ctx.cookies.parse_set_cookie(&parsed_url, sc);
            }
        }
        let final_origin = origin_of(&final_url);
        if !final_origin.is_empty() && !ls.is_empty() {
            ctx.set_origin_storage(&final_origin, ls.clone());
        }

        let loader_id = format!("loader-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let seq = self.tick_seq();
        let doc_body_stored = StoredResponseBody::from_bytes(resp.body.clone(), resp.content_type.clone());
        let info = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.url = final_url.clone();
            t.local_storage = ls;
            t.session_storage = ss;
            t.scroll_x = updated_sx;
            t.scroll_y = updated_sy;
            t.child_frames = child_frames;
            t.child_frame_docs = child_frame_docs;
            t.push_network(net_entry);
            t.push_response_body(doc_req_id, doc_body_stored);
            for (ne, sb) in sub_net_entries.into_iter().chain(js_nav_entries) {
                let rid = ne.request_id.clone();
                t.push_network(ne);
                t.push_response_body(rid, sb);
            }
            for c in &new_console {
                t.push_console(c.clone());
            }
            t.dialogs.extend(new_dialogs.clone());
            t.live_js = new_live_js;
            if t.live_js.is_some() {
                t.last_js_seq = seq;
            }
            t.replace_loaded_doc(doc, external_sheets);
            t.last_response_body = if html.len() <= 256 * 1024 {
                Some(html)
            } else {
                None
            };
            if push_history {
                t.push_history_entry(final_url.clone());
            }
            t.info()
        };

        for c in new_console {
            self.emit(BrowserEvent::RuntimeConsoleApiCalled {
                tab_id: tab_id.to_string(),
                level: c.level,
                text: c.text,
                timestamp_ms: c.timestamp_ms,
            });
        }
        for ex in new_exceptions {
            self.emit(BrowserEvent::RuntimeExceptionThrown {
                tab_id: tab_id.to_string(),
                text: ex,
            });
        }
        for d in new_dialogs {
            self.emit(BrowserEvent::PageDialogOpening {
                tab_id: tab_id.to_string(),
                kind: d.kind,
                message: d.message,
                default_prompt: d.default_prompt,
            });
        }
        for (bname, bpayload) in new_bindings {
            self.emit(BrowserEvent::RuntimeBindingCalled {
                tab_id: tab_id.to_string(),
                name: bname,
                payload: bpayload,
            });
        }
        self.emit(BrowserEvent::PageFrameNavigated {
            tab_id: tab_id.to_string(),
            url: final_url,
            loader_id,
        });
        self.emit(BrowserEvent::PageDomContentEventFired {
            tab_id: tab_id.to_string(),
        });
        self.emit(BrowserEvent::PageLoadEventFired {
            tab_id: tab_id.to_string(),
        });
        self.emit(BrowserEvent::PageFrameStoppedLoading {
            tab_id: tab_id.to_string(),
        });

        self.enforce_memory_budget();
        Ok(info)
    }

    async fn fetch_subresources(
        &self,
        tab_id: &str,
        urls: Vec<String>,
        rtype: ResourceType,
        profile: &BrowserProfile,
        cookies: &Arc<CookieJar>,
        extra_headers: &[(String, String)],
    ) -> Vec<(NetworkEntry, StoredResponseBody, String)> {
        let sem = Arc::new(Semaphore::new(6));
        let mut handles = Vec::with_capacity(urls.len());
        for url in urls {
            let permit = Arc::clone(&sem);
            let http = Arc::clone(&self.http);
            let profile = profile.clone();
            let cookies = Arc::clone(cookies);
            let hdrs = extra_headers.to_vec();
            let req_id = self.next_req_id();
            let events = self.events.clone();
            let tid = tab_id.to_string();
            handles.push(tokio::spawn(async move {
                let _p = permit.acquire_owned().await;
                let _ = events.send(BrowserEvent::NetworkRequestWillBeSent {
                    tab_id: tid.clone(),
                    request_id: req_id.clone(),
                    url: url.clone(),
                    method: "GET".into(),
                    headers: HashMap::new(),
                    resource_type: rtype.as_cdp_str().into(),
                });
                let mut req = FetchRequest::get(&url).with_type(rtype);
                req.use_cache = true;
                req.timeout = std::time::Duration::from_secs(10);
                match http.fetch(&req, &profile, &cookies, &hdrs).await {
                    Ok(resp) => {
                        let resp_map: HashMap<String, String> =
                            resp.headers.iter().cloned().collect();
                        let _ = events.send(BrowserEvent::NetworkResponseReceived {
                            tab_id: tid.clone(),
                            request_id: req_id.clone(),
                            url: resp.final_url.clone(),
                            status: resp.status,
                            mime_type: resp.content_type.clone(),
                            protocol: resp.protocol.clone(),
                            remote_ip: resp.remote_ip.clone(),
                            headers: resp_map.clone(),
                            resource_type: rtype.as_cdp_str().into(),
                        });
                        let _ = events.send(BrowserEvent::NetworkLoadingFinished {
                            tab_id: tid,
                            request_id: req_id.clone(),
                            encoded_bytes: resp.body.len(),
                        });
                        let text = resp.text();
                        let entry = NetworkEntry {
                            request_id: req_id,
                            url: resp.final_url,
                            method: "GET".into(),
                            status: resp.status,
                            mime_type: resp.content_type.clone(),
                            timing_ms: resp.timing_ms,
                            encoded_bytes: resp.body.len(),
                            from_cache: resp.from_cache,
                            resource_type: rtype.as_cdp_str().into(),
                            protocol: resp.protocol,
                            remote_ip: resp.remote_ip,
                            headers: HashMap::new(),
                            response_headers: resp_map,
                        };
                        let stored =
                            StoredResponseBody::from_bytes(resp.body, resp.content_type);
                        Some((entry, stored, text))
                    }
                    Err(e) => {
                        let _ = events.send(BrowserEvent::NetworkLoadingFailed {
                            tab_id: tid,
                            request_id: req_id,
                            error_text: e.to_string(),
                            resource_type: rtype.as_cdp_str().into(),
                        });
                        None
                    }
                }
            }));
        }
        let mut out = Vec::new();
        for h in handles {
            if let Ok(Some(item)) = h.await {
                out.push(item);
            }
        }
        out
    }

    pub fn set_document_content(&self, tab_id: &str, html: &str) -> Result<TabInfo> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let ctx = self.get_context(&ctx_id)?;
        let profile = ctx.profile.read().clone();
        let run_js = self.config.read().run_inline_scripts;
        let seq = self.tick_seq();

        let info = {
            let mut t = tab_arc.lock();
            let cur_url = t.url.clone();
            t.last_touched_seq = seq;
            t.load_html(cur_url, html, Vec::new(), false, run_js, &profile, &ctx.cookies);
            t.info()
        };
        self.enforce_memory_budget();
        Ok(info)
    }

    pub async fn reload(&self, tab_id: &str) -> Result<TabInfo> {
        let url = self.get_tab(tab_id)?.lock().url.clone();
        self.navigate_internal(tab_id, FetchRequest::get(url), false).await
    }

    pub fn navigation_history(&self, tab_id: &str) -> Result<(usize, Vec<HistoryEntry>)> {
        let tab = self.get_tab(tab_id)?;
        let t = tab.lock();
        Ok((t.history_index, t.history.clone()))
    }

    pub async fn navigate_to_history_entry(&self, tab_id: &str, entry_id: u32) -> Result<TabInfo> {
        let url = {
            let tab = self.get_tab(tab_id)?;
            let mut t = tab.lock();
            let pos = t
                .history
                .iter()
                .position(|h| h.id == entry_id)
                .ok_or_else(|| NeroError::InvalidUrl(format!("history entry {entry_id} not found")))?;
            t.history_index = pos;
            t.history[pos].url.clone()
        };
        self.navigate_internal(tab_id, FetchRequest::get(url), false).await
    }

    pub async fn go_back(&self, tab_id: &str) -> Result<Option<TabInfo>> {
        let url = {
            let tab = self.get_tab(tab_id)?;
            let mut t = tab.lock();
            if t.history_index == 0 {
                return Ok(None);
            }
            t.history_index -= 1;
            t.history[t.history_index].url.clone()
        };
        let info = self.navigate_internal(tab_id, FetchRequest::get(url), false).await?;
        Ok(Some(info))
    }

    pub async fn go_forward(&self, tab_id: &str) -> Result<Option<TabInfo>> {
        let url = {
            let tab = self.get_tab(tab_id)?;
            let mut t = tab.lock();
            if t.history_index + 1 >= t.history.len() {
                return Ok(None);
            }
            t.history_index += 1;
            t.history[t.history_index].url.clone()
        };
        let info = self.navigate_internal(tab_id, FetchRequest::get(url), false).await?;
        Ok(Some(info))
    }

    pub fn snapshot(&self, tab_id: &str, mode: SnapshotMode, max_chars: usize) -> Result<AgentSnapshot> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let seq = self.tick_seq();
        let snap = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.snapshot(mode, max_chars, &profile)?
        };
        self.enforce_memory_budget();
        Ok(snap)
    }

    pub fn ax_tree(&self, tab_id: &str) -> Result<Vec<AXNode>> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let seq = self.tick_seq();
        let nodes = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.ensure_hot(&profile)?;
            match &t.payload {
                TabPayload::Hot(h) => h.ax.nodes.clone(),
                _ => Vec::new(),
            }
        };
        self.enforce_memory_budget();
        Ok(nodes)
    }

    pub fn extract(&self, tab_id: &str) -> Result<PageExtract> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let seq = self.tick_seq();
        let ext = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.extract(&profile)?
        };
        self.enforce_memory_budget();
        Ok(ext)
    }

    /// Ultra-fast Readability article extraction directly from the tab's Arena DOM
    /// (skips full CSS layout calculation for maximum speed and minimal RAM).
    pub fn read_article(&self, tab_id: &str) -> Result<Article> {
        let tab_arc = self.get_tab(tab_id)?;
        let seq = self.tick_seq();
        let mut t = tab_arc.lock();
        t.last_touched_seq = seq;
        let url = t.url.clone();
        let doc = t.doc_ref()?;
        Ok(extract_article(doc, &url))
    }

    /// Parallel zero-bloat batch article reader: concurrently fetches and extracts
    /// multiple article URLs with bounded concurrency, discarding DOMs immediately after extraction.
    pub async fn batch_read_articles(
        &self,
        urls: Vec<String>,
        max_concurrency: usize,
    ) -> Vec<BatchArticleResult> {
        let sem = Arc::new(Semaphore::new(max_concurrency.clamp(1, 32)));
        let ctx = self
            .get_context("default")
            .expect("default context always exists");
        let profile = ctx.profile.read().clone();
        let cookies = Arc::clone(&ctx.cookies);
        let http = Arc::clone(&self.http);

        let mut handles = Vec::with_capacity(urls.len());
        for url in urls {
            let permit = Arc::clone(&sem);
            let http = Arc::clone(&http);
            let profile = profile.clone();
            let cookies = Arc::clone(&cookies);
            handles.push(tokio::spawn(async move {
                let _p = permit.acquire_owned().await;
                let t0 = std::time::Instant::now();
                let req = FetchRequest::get(&url);
                match http.fetch(&req, &profile, &cookies, &[]).await {
                    Ok(resp) => {
                        let html = resp.text();
                        let doc = parse_html(&html);
                        let gate = detect_access_gate(&doc, Some(resp.status));
                        let article = if gate.gated {
                            None
                        } else {
                            Some(extract_article(&doc, &resp.final_url))
                        };
                        BatchArticleResult {
                            url: resp.final_url,
                            ok: !gate.gated,
                            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                            article,
                            gate: Some(gate),
                            error: None,
                        }
                    }
                    Err(e) => BatchArticleResult {
                        url,
                        ok: false,
                        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                        article: None,
                        gate: None,
                        error: Some(e.to_string()),
                    },
                }
            }));
        }

        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            if let Ok(item) = h.await {
                out.push(item);
            }
        }
        out
    }

    /// Passively checks whether a tab is gated by a CAPTCHA or human-verification challenge.
    /// Never attempts to solve or bypass — reports clean human-handoff status.
    pub fn check_gate(&self, tab_id: &str) -> Result<GateReport> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let last_status = t.network_log.back().map(|n| n.status);
        let doc = t.doc_ref()?;
        Ok(detect_access_gate(doc, last_status))
    }

    /// Discovers all images (`<img>`, `<picture>`, `srcset`, `<figure>`, `og:image`, `twitter:image`)
    /// in a tab with optional keyword filter, allocating zero pixel buffers.
    pub fn list_images(&self, tab_id: &str, query: Option<&str>) -> Result<Vec<PageImage>> {
        let tab_arc = self.get_tab(tab_id)?;
        let seq = self.tick_seq();
        let mut t = tab_arc.lock();
        t.last_touched_seq = seq;
        let url = t.url.clone();
        t.thaw_to_warm()?;
        let imgs = match &t.payload {
            TabPayload::Hot(h) => extract_page_images(&h.doc, Some(&h.layout), &url, query),
            TabPayload::Warm(w) => extract_page_images(&w.doc, None, &url, query),
            TabPayload::Frozen { .. } => unreachable!(),
        };
        Ok(imgs)
    }

    /// Fetches an image on demand (by URL or tab image index), inspects binary headers
    /// without pixel decoding, and returns metadata + optional base64 for multimodal vision models.
    pub async fn view_image(
        &self,
        tab_id: Option<&str>,
        url_or_index: &str,
        include_base64: bool,
    ) -> Result<ViewedImage> {
        let target_url = if let Some(tid) = tab_id {
            if let Ok(idx) = url_or_index.parse::<usize>() {
                let imgs = self.list_images(tid, None)?;
                imgs.get(idx)
                    .map(|i| i.src.clone())
                    .ok_or_else(|| NeroError::InvalidUrl(format!("image index {idx} out of range")))?
            } else {
                url_or_index.to_string()
            }
        } else {
            url_or_index.to_string()
        };

        let ctx_id = if let Some(tid) = tab_id {
            self.get_tab(tid)?.lock().context_id.clone()
        } else {
            "default".into()
        };
        let ctx = self.get_context(&ctx_id)?;
        let profile = ctx.profile.read().clone();
        fetch_image_for_view(
            &self.http,
            &self.image_cache,
            &target_url,
            include_base64,
            &profile,
            &ctx.cookies,
        )
        .await
    }

    /// Searches images across public providers (`wikimedia`, `openverse`) OR across all
    /// open tabs in the fleet (`fleet`).
    pub async fn search_images(
        &self,
        query: &str,
        limit: usize,
        provider: &str,
    ) -> Result<Vec<ImageSearchResult>> {
        if provider.eq_ignore_ascii_case("fleet") {
            let tabs: Vec<Arc<Mutex<Tab>>> = self.tabs.read().values().cloned().collect();
            let mut results = Vec::new();
            for tab in tabs {
                if results.len() >= limit {
                    break;
                }
                let mut t = tab.lock();
                let was_frozen = matches!(t.payload, TabPayload::Frozen { .. });
                if t.thaw_to_warm().is_err() {
                    continue;
                }
                let url = t.url.clone();
                let imgs = match &t.payload {
                    TabPayload::Hot(h) => {
                        extract_page_images(&h.doc, Some(&h.layout), &url, Some(query))
                    }
                    TabPayload::Warm(w) => extract_page_images(&w.doc, None, &url, Some(query)),
                    TabPayload::Frozen { .. } => Vec::new(),
                };
                for img in imgs {
                    results.push(ImageSearchResult {
                        title: if img.alt.is_empty() {
                            img.caption.unwrap_or_else(|| img.source_kind.clone())
                        } else {
                            img.alt
                        },
                        image_url: img.src,
                        thumb_url: None,
                        width: img.declared_width,
                        height: img.declared_height,
                        mime_type: None,
                        source_page: Some(url.clone()),
                        provider: "fleet".into(),
                    });
                    if results.len() >= limit {
                        break;
                    }
                }
                if was_frozen {
                    t.freeze();
                }
            }
            return Ok(results);
        }

        let ctx = self.get_context("default")?;
        let profile = ctx.profile.read().clone();
        search_web_images(&self.http, query, limit, provider, &profile, &ctx.cookies).await
    }

    pub fn image_cache_stats(&self) -> (usize, usize, usize) {
        self.image_cache.stats()
    }

    pub fn eval_js(&self, tab_id: &str, expression: &str) -> Result<EvalResult> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let ctx = self.get_context(&ctx_id)?;
        let profile = ctx.profile.read().clone();
        let opts = self.config.read().js_options.clone();
        let seq = self.tick_seq();
        let mut t = tab_arc.lock();
        t.last_touched_seq = seq;
        t.eval_js_with_opts(expression, &profile, &ctx.cookies, opts, None)
    }

    /// Async JS evaluation supporting live persistent QuickJS-NG sessions, `fetch()`/`XHR`, and `awaitPromise`.
    pub async fn eval_js_async(
        &self,
        tab_id: &str,
        expression: &str,
        await_promise: bool,
    ) -> Result<EvalResult> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let ctx = self.get_context(&ctx_id)?;
        let (tab_extra, profile_override, init_scripts, cookies_url, has_live_js) = {
            let t = tab_arc.lock();
            (
                t.extra_headers.clone(),
                t.profile_override.clone(),
                t.init_scripts.iter().map(|(_, s)| s.clone()).collect::<Vec<_>>(),
                t.url.clone(),
                t.live_js.is_some(),
            )
        };
        let profile = profile_override.unwrap_or_else(|| ctx.profile.read().clone());
        let mut headers = ctx.extra_headers.read().clone();
        headers.extend(tab_extra);
        let cookies_hdr = Url::parse(&cookies_url)
            .map(|u| ctx.cookies.cookie_header_for(&u, false))
            .unwrap_or_default();
        let mut js_opts = self.config.read().js_options.clone();
        js_opts.await_promise = await_promise;

        let net_log_buf: Arc<Mutex<Vec<(NetworkEntry, StoredResponseBody)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let handler = Arc::new(FleetJsNetHandler {
            handle: tokio::runtime::Handle::current(),
            http: Arc::clone(&self.http),
            ws_hub: Arc::clone(&self.ws_hub),
            security_policy: self.config.read().security_policy.clone(),
            profile: profile.clone(),
            cookies: Arc::clone(&ctx.cookies),
            extra_headers: headers,
            events: self.events.clone(),
            tab_id: tab_id.to_string(),
            req_counter: Arc::new(std::sync::atomic::AtomicU64::new(
                self.req_counter.fetch_add(100, Ordering::Relaxed),
            )),
            recorded: Arc::clone(&net_log_buf),
        });

        // Fast path: evaluate directly inside the tab's persistent LiveJsSession
        if has_live_js {
            let expr = expression.to_string();
            let timeout_ms = js_opts.timeout_ms;
            let live_tab = Arc::clone(&tab_arc);
            let live_handler = Arc::clone(&handler);
            let ch = Some(cookies_hdr.clone());
            let run_live = tokio::task::spawn_blocking(move || {
                let t = live_tab.lock();
                if let Some(sess) = &t.live_js {
                    let res = sess.evaluate(expr, await_promise, timeout_ms, ch, Some(live_handler));
                    Some(res)
                } else {
                    None
                }
            })
            .await
            .map_err(|e| NeroError::JavaScript(format!("js live eval join error: {e}")))?;

            if let Some(Ok((obj, exc, mut delta))) = run_live {
                let seq = self.tick_seq();
                let recorded = std::mem::take(&mut *net_log_buf.lock());
                let console_out = delta.console.clone();
                let dialogs_out = delta.dialogs.clone();
                let nav_out = delta.navigated_to.clone();
                let origin_after = origin_of(&delta.url);
                let ls_snapshot = delta.local_storage.clone();
                let idb_snap = delta.idb_data.take();
                let cache_snap = delta.cache_data.take();
                let bindings = {
                    let mut t = tab_arc.lock();
                    t.last_touched_seq = seq;
                    t.last_js_seq = seq;
                    for (ne, sb) in recorded {
                        let rid = ne.request_id.clone();
                        t.push_network(ne);
                        t.push_response_body(rid, sb);
                    }
                    t.apply_js_delta(delta, &ctx.cookies)
                };
                if let Some(ls) = ls_snapshot {
                    ctx.set_origin_storage(&origin_after, ls);
                }
                if let Some(idb) = idb_snap {
                    ctx.set_origin_idb(&origin_after, idb);
                }
                if let Some(cs) = cache_snap {
                    ctx.set_origin_caches(&origin_after, cs);
                }
                for (bname, bpayload) in bindings {
                    self.emit(BrowserEvent::RuntimeBindingCalled {
                        tab_id: tab_id.to_string(),
                        name: bname,
                        payload: bpayload,
                    });
                }
                for c in &console_out {
                    self.emit(BrowserEvent::RuntimeConsoleApiCalled {
                        tab_id: tab_id.to_string(),
                        level: c.level.clone(),
                        text: c.text.clone(),
                        timestamp_ms: c.timestamp_ms,
                    });
                }
                if let Some(ex) = &exc {
                    self.emit(BrowserEvent::RuntimeExceptionThrown {
                        tab_id: tab_id.to_string(),
                        text: ex.clone(),
                    });
                }
                return Ok(EvalResult {
                    result: obj,
                    console: console_out,
                    exception: exc,
                    steps_executed: 1,
                    navigated_to: nav_out,
                    dialogs: dialogs_out,
                });
            }
        }

        let (mut doc, mut ls, mut ss, sheets, history_urls, history_index, sx, sy) = {
            let mut t = tab_arc.lock();
            t.thaw_to_warm()?;
            t.demote_to_warm();
            let doc = std::mem::take(t.doc_mut()?);
            let sheets = t.external_sheets_cloned();
            let origin_key = origin_of(&t.url);
            let shared_ls = if !origin_key.is_empty() {
                ctx.get_origin_storage(&origin_key)
            } else {
                t.local_storage.clone()
            };
            (
                doc,
                shared_ls,
                t.session_storage.clone(),
                sheets,
                t.history.iter().map(|h| h.url.clone()).collect::<Vec<_>>(),
                t.history_index,
                t.scroll_x,
                t.scroll_y,
            )
        };

        let expr = expression.to_string();
        let prof_for_js = profile.clone();
        let mut url_copy = cookies_url;
        let run = tokio::task::spawn_blocking(move || {
            let mut host = JsHostState {
                doc: &mut doc,
                url: &mut url_copy,
                profile: &prof_for_js,
                local_storage: &mut ls,
                session_storage: &mut ss,
                cookies_header: cookies_hdr,
                set_cookies: Vec::new(),
                console: Vec::new(),
                navigated_to: None,
                dialogs: Vec::new(),
                external_sheets: sheets.clone(),
                net_handler: Some(handler),
                options: js_opts,
                scroll_x: sx,
                scroll_y: sy,
                history_urls,
                history_index,
            };
            let res = JsRuntime::evaluate_with_init(&mut host, &init_scripts, &expr);
            let set_c = std::mem::take(&mut host.set_cookies);
            let out_sx = host.scroll_x;
            let out_sy = host.scroll_y;
            (doc, url_copy, ls, ss, sheets, set_c, out_sx, out_sy, res)
        })
        .await
        .map_err(|e| NeroError::JavaScript(format!("js eval task join error: {e}")))?;

        let (doc, new_url, ls, ss, sheets, set_c, out_sx, out_sy, res) = run;
        if let Ok(u) = Url::parse(&new_url) {
            for sc in &set_c {
                ctx.cookies.parse_set_cookie(&u, sc);
            }
        }
        let origin_after = origin_of(&new_url);
        if !origin_after.is_empty() && !ls.is_empty() {
            ctx.set_origin_storage(&origin_after, ls.clone());
        }
        let seq = self.tick_seq();
        let recorded = std::mem::take(&mut *net_log_buf.lock());
        {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.url = new_url;
            t.local_storage = ls;
            t.session_storage = ss;
            t.scroll_x = out_sx;
            t.scroll_y = out_sy;
            t.replace_loaded_doc(doc, sheets);
            for (ne, sb) in recorded {
                let rid = ne.request_id.clone();
                t.push_network(ne);
                t.push_response_body(rid, sb);
            }
            for c in &res.console {
                t.push_console(c.clone());
            }
            t.dialogs.extend(res.dialogs.clone());
        }
        for c in &res.console {
            self.emit(BrowserEvent::RuntimeConsoleApiCalled {
                tab_id: tab_id.to_string(),
                level: c.level.clone(),
                text: c.text.clone(),
                timestamp_ms: c.timestamp_ms,
            });
        }
        if let Some(ex) = &res.exception {
            self.emit(BrowserEvent::RuntimeExceptionThrown {
                tab_id: tab_id.to_string(),
                text: ex.clone(),
            });
        }
        Ok(res)
    }

    pub async fn act(&self, tab_id: &str, action: AgentAction) -> Result<ActionResult> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let ctx = self.get_context(&ctx_id)?;
        let profile = ctx.profile.read().clone();
        let seq = self.tick_seq();

        // Dispatch live DOM events first when the tab has a persistent QuickJS-NG session,
        // honoring `event.preventDefault()` on clicks, form submits, and SPA routers!
        let has_live_js = tab_arc.lock().live_js.is_some();
        if has_live_js {
            match &action {
                AgentAction::Click { target, x, y } => {
                    let resolved_nid = {
                        let mut t = tab_arc.lock();
                        t.ensure_hot(&profile)?;
                        if let Some(tgt) = target {
                            t.resolve_target_pub(tgt, &profile).ok()
                        } else if let (Some(px), Some(py)) = (x, y) {
                            match &t.payload {
                                TabPayload::Hot(h) => h.layout.hit_test(*px, *py),
                                _ => None,
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(nid) = resolved_nid {
                        let live_tab = Arc::clone(&tab_arc);
                        let run = tokio::task::spawn_blocking(move || {
                            let t = live_tab.lock();
                            t.live_js.as_ref().map(|s| s.dispatch_event(nid, "click", "{}", None, None))
                        })
                        .await
                        .ok()
                        .flatten();
                        if let Some(Ok((allowed, _exc, mut delta))) = run {
                            let js_nav = delta.navigated_to.clone();
                            let origin_after = origin_of(&delta.url);
                            let ls_snap = delta.local_storage.clone();
                            let idb_snap = delta.idb_data.take();
                            let cache_snap = delta.cache_data.take();
                            let bindings = {
                                let mut t = tab_arc.lock();
                                t.last_touched_seq = seq;
                                t.last_js_seq = seq;
                                t.apply_js_delta(delta, &ctx.cookies)
                            };
                            if let Some(ls) = ls_snap {
                                ctx.set_origin_storage(&origin_after, ls);
                            }
                            if let Some(idb) = idb_snap {
                                ctx.set_origin_idb(&origin_after, idb);
                            }
                            if let Some(cs) = cache_snap {
                                ctx.set_origin_caches(&origin_after, cs);
                            }
                            for (bn, bp) in bindings {
                                self.emit(BrowserEvent::RuntimeBindingCalled {
                                    tab_id: tab_id.to_string(),
                                    name: bn,
                                    payload: bp,
                                });
                            }
                            if let Some(next_url) = js_nav {
                                let _ = self.navigate(tab_id, &next_url).await?;
                                return Ok(ActionResult {
                                    ok: true,
                                    detail: format!("clicked node {} (live JS navigated -> {next_url})", nid.0),
                                    navigate_to: Some(next_url),
                                    pending_submit: None,
                                });
                            }
                            if !allowed {
                                return Ok(ActionResult {
                                    ok: true,
                                    detail: format!("clicked node {} (handled by live JS preventDefault)", nid.0),
                                    navigate_to: None,
                                    pending_submit: None,
                                });
                            }
                        }
                    }
                }
                AgentAction::Type { target, .. } | AgentAction::Select { target, .. } => {
                    let is_type = matches!(action, AgentAction::Type { .. });
                    let res = {
                        let mut t = tab_arc.lock();
                        t.last_touched_seq = seq;
                        t.perform_action(action.clone(), &profile, &ctx.cookies)?
                    };
                    if res.ok {
                        let tgt = target.clone();
                        let nid_opt = tab_arc.lock().resolve_target_pub(&tgt, &profile).ok();
                        if let Some(nid) = nid_opt {
                            let live_tab = Arc::clone(&tab_arc);
                            let evs = if is_type { vec!["input", "change"] } else { vec!["change"] };
                            for ev_name in evs {
                                let lt = Arc::clone(&live_tab);
                                if let Ok(Some(Ok((_, _, delta)))) = tokio::task::spawn_blocking(move || {
                                    lt.lock().live_js.as_ref().map(|s| s.dispatch_event(nid, ev_name, "{}", None, None))
                                }).await {
                                    let origin_after = origin_of(&delta.url);
                                    let ls_snap = delta.local_storage.clone();
                                    let bindings = tab_arc.lock().apply_js_delta(delta, &ctx.cookies);
                                    if let Some(ls) = ls_snap {
                                        ctx.set_origin_storage(&origin_after, ls);
                                    }
                                    for (bn, bp) in bindings {
                                        self.emit(BrowserEvent::RuntimeBindingCalled {
                                            tab_id: tab_id.to_string(),
                                            name: bn,
                                            payload: bp,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    return Ok(res);
                }
                _ => {}
            }
        }

        let res = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.perform_action(action, &profile, &ctx.cookies)?
        };

        if let Some(sub) = &res.pending_submit {
            if sub.method.eq_ignore_ascii_case("POST") {
                let mut req = FetchRequest::get(sub.url.clone());
                req.method = "POST".into();
                if let Some(ct) = &sub.content_type {
                    req.headers.push(("Content-Type".into(), ct.clone()));
                }
                req.body = sub.body.clone();
                let _ = self.navigate_with_request(tab_id, req).await?;
                return Ok(res);
            }
        }
        if let Some(next_url) = &res.navigate_to {
            let _ = self.navigate(tab_id, next_url).await?;
        }
        Ok(res)
    }

    pub async fn batch_act(
        &self,
        tab_id: &str,
        actions: Vec<AgentAction>,
        stop_on_error: bool,
    ) -> Result<BatchActResult> {
        let mut results = Vec::with_capacity(actions.len());
        let mut all_ok = true;
        for action in actions {
            let r = self.act(tab_id, action).await?;
            if !r.ok {
                all_ok = false;
                results.push(r);
                if stop_on_error {
                    break;
                }
            } else {
                results.push(r);
            }
        }
        let tab = self.tab_info(tab_id)?;
        Ok(BatchActResult {
            ok: all_ok,
            results,
            tab,
        })
    }

    pub async fn search_web(
        &self,
        query: &str,
        limit: usize,
        provider: &str,
        lang: Option<&str>,
    ) -> Result<Vec<WebSearchResult>> {
        let limit = limit.clamp(1, 30);
        if provider.eq_ignore_ascii_case("fleet") {
            let needle = query.trim().to_ascii_lowercase();
            if needle.is_empty() {
                return Ok(Vec::new());
            }
            let tabs: Vec<Arc<Mutex<Tab>>> = self.tabs.read().values().cloned().collect();
            let mut scored: Vec<(u64, WebSearchResult)> = Vec::new();
            for tab in tabs {
                let mut t = tab.lock();
                let was_frozen = matches!(t.payload, TabPayload::Frozen { .. });
                if t.thaw_to_warm().is_err() {
                    continue;
                }
                let url = t.url.clone();
                let title = t.title.clone();
                let body_text = t
                    .doc_ref()
                    .ok()
                    .map(|d| d.inner_text(d.body().unwrap_or_else(|| d.root())))
                    .unwrap_or_default();
                if was_frozen {
                    t.freeze();
                }

                let t_low = title.to_ascii_lowercase();
                let u_low = url.to_ascii_lowercase();
                let b_low = body_text.to_ascii_lowercase();
                let mut score = 0u64;
                if t_low.contains(&needle) {
                    score += 10;
                }
                if u_low.contains(&needle) {
                    score += 5;
                }
                if let Some(byte_pos) = b_low.find(&needle) {
                    score += 2;
                    let snippet = extract_utf8_snippet(&body_text, byte_pos, 180);
                    scored.push((
                        score,
                        WebSearchResult {
                            title: if title.is_empty() { url.clone() } else { title },
                            url,
                            snippet,
                            provider: "fleet".into(),
                            published_at: None,
                            score: Some(score),
                        },
                    ));
                } else if score > 0 {
                    let snippet = body_text.chars().take(180).collect();
                    scored.push((
                        score,
                        WebSearchResult {
                            title: if title.is_empty() { url.clone() } else { title },
                            url,
                            snippet,
                            provider: "fleet".into(),
                            published_at: None,
                            score: Some(score),
                        },
                    ));
                }
            }
            scored.sort_by_key(|a| std::cmp::Reverse(a.0));
            return Ok(scored.into_iter().take(limit).map(|(_, r)| r).collect());
        }

        let ctx = self.get_context("default")?;
        let profile = ctx.profile.read().clone();
        search_web(&self.http, query, limit, provider, lang, &profile, &ctx.cookies).await
    }

    pub fn focus_node(&self, tab_id: &str, node: NodeId) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let doc = t.doc_mut()?;
        if doc.get(node).is_none() {
            return Err(NeroError::NodeNotFound(node.0));
        }
        doc.focus(node);
        Ok(())
    }

    pub fn insert_text(&self, tab_id: &str, text: &str) -> Result<bool> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let doc = t.doc_mut()?;
        let Some(fid) = doc.focused_node else {
            return Ok(false);
        };
        if doc.is_disabled(fid) || doc.is_inert(fid) {
            return Ok(false);
        }
        let next = format!("{}{text}", doc.form_value(fid));
        doc.set_form_value(fid, next);
        Ok(true)
    }

    pub fn hit_test(&self, tab_id: &str, x: f32, y: f32) -> Result<Option<NodeId>> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        t.ensure_hot(&profile)?;
        let TabPayload::Hot(h) = &t.payload else {
            unreachable!()
        };
        Ok(h.layout.hit_test(x, y))
    }

    pub fn layout_metrics(&self, tab_id: &str) -> Result<(f32, f32, f32, f32, f32, f32)> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        t.ensure_hot(&profile)?;
        let scroll_x = t.scroll_x;
        let scroll_y = t.scroll_y;
        let TabPayload::Hot(h) = &t.payload else {
            unreachable!()
        };
        Ok((
            h.layout.viewport.width as f32,
            h.layout.viewport.height as f32,
            scroll_x,
            scroll_y,
            h.layout.viewport.width as f32,
            h.layout.document_height,
        ))
    }

    pub fn query_selector(&self, tab_id: &str, root: NodeId, selector: &str) -> Result<Option<NodeId>> {
        let tab_arc = self.get_tab(tab_id)?;
        let seq = self.tick_seq();
        let mut t = tab_arc.lock();
        t.last_touched_seq = seq;
        let doc = t.doc_ref()?;
        query_selector(doc, root, selector)
    }

    pub fn query_selector_all(&self, tab_id: &str, root: NodeId, selector: &str) -> Result<Vec<NodeId>> {
        let tab_arc = self.get_tab(tab_id)?;
        let seq = self.tick_seq();
        let mut t = tab_arc.lock();
        t.last_touched_seq = seq;
        let doc = t.doc_ref()?;
        query_selector_all(doc, root, selector)
    }

    pub fn outer_html(&self, tab_id: &str, node: NodeId) -> Result<String> {
        let tab_arc = self.get_tab(tab_id)?;
        let seq = self.tick_seq();
        let mut t = tab_arc.lock();
        t.last_touched_seq = seq;
        let doc = t.doc_ref()?;
        if doc.get(node).is_none() {
            return Err(NeroError::NodeNotFound(node.0));
        }
        Ok(doc.outer_html(node))
    }

    pub fn set_outer_html(&self, tab_id: &str, node: NodeId, html: &str) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let doc = t.doc_mut()?;
        if doc.get(node).is_none() {
            return Err(NeroError::NodeNotFound(node.0));
        }
        doc.set_outer_html(node, html);
        Ok(())
    }

    pub fn get_attributes(&self, tab_id: &str, node: NodeId) -> Result<Vec<String>> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let doc = t.doc_ref()?;
        if doc.get(node).is_none() {
            return Err(NeroError::NodeNotFound(node.0));
        }
        let mut flat = Vec::new();
        for (k, v) in doc.attrs_iter(node) {
            flat.push(k.as_str().to_string());
            flat.push(v.to_string());
        }
        Ok(flat)
    }

    pub fn set_attribute(&self, tab_id: &str, node: NodeId, name: &str, value: &str) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let doc = t.doc_mut()?;
        if doc.get(node).is_none() {
            return Err(NeroError::NodeNotFound(node.0));
        }
        doc.set_attr(node, nero_core::intern_lower(name), value);
        Ok(())
    }

    pub fn remove_node(&self, tab_id: &str, node: NodeId) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let doc = t.doc_mut()?;
        doc.detach_node(node);
        Ok(())
    }

    pub fn get_box_model(&self, tab_id: &str, node: NodeId) -> Result<BoxModel> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        t.ensure_hot(&profile)?;
        let TabPayload::Hot(h) = &t.payload else {
            unreachable!()
        };
        h.layout
            .get(node)
            .map(|b| b.box_model)
            .ok_or(NeroError::NodeNotFound(node.0))
    }

    pub fn get_computed_style(&self, tab_id: &str, node: NodeId) -> Result<Vec<(String, String)>> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let base = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        let profile = t.profile_override.clone().unwrap_or(base);
        t.ensure_hot(&profile)?;
        let TabPayload::Hot(h) = &t.payload else {
            unreachable!()
        };
        h.styles
            .get(node)
            .map(|s| s.to_cdp_properties())
            .ok_or(NeroError::NodeNotFound(node.0))
    }

    pub fn get_matched_styles(
        &self,
        tab_id: &str,
        node: NodeId,
    ) -> Result<Vec<nero_style::MatchedRule>> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let base = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        let profile = t.profile_override.clone().unwrap_or(base);
        t.ensure_hot(&profile)?;
        let TabPayload::Hot(h) = &t.payload else {
            unreachable!()
        };
        Ok(nero_style::StyleEngine::matched_rules_for_node(
            &h.doc,
            &h.external_sheets,
            profile.viewport,
            node,
        ))
    }

    pub fn set_emulated_media(
        &self,
        tab_id: &str,
        media: Option<&str>,
        features: &[(String, String)],
    ) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let base = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        let mut p = t.profile_override.clone().unwrap_or(base);
        if let Some(m) = media {
            match m.to_ascii_lowercase().as_str() {
                "print" => p.viewport.print_media = true,
                "screen" | "" => p.viewport.print_media = false,
                _ => {}
            }
        }
        for (name, value) in features {
            if name.eq_ignore_ascii_case("prefers-color-scheme") {
                p.viewport.prefers_dark = value.eq_ignore_ascii_case("dark");
            }
        }
        t.profile_override = Some(p.clone());
        if let Some(sess) = &t.live_js {
            sess.update_profile(p);
        }
        t.demote_to_warm();
        Ok(())
    }

    pub fn add_binding(&self, tab_id: &str, name: &str) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        if !t.js_bindings.iter().any(|b| b == name) {
            t.js_bindings.push(name.to_string());
        }
        if let Some(sess) = &t.live_js {
            sess.add_binding(name);
        }
        Ok(())
    }

    pub fn save_profile(&self) -> Result<()> {
        let dir = self.config.read().profile_dir.clone().ok_or_else(|| {
            NeroError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no --profile-dir configured",
            ))
        })?;
        let ctx = self.get_context("default")?;
        let history: Vec<String> = self
            .tabs
            .read()
            .values()
            .flat_map(|t| {
                t.lock()
                    .history
                    .iter()
                    .map(|h| h.url.clone())
                    .filter(|u| !u.starts_with("about:"))
                    .collect::<Vec<_>>()
            })
            .take(512)
            .collect();
        let prof = PersistedProfile {
            cookies: ctx.cookies.export_all(),
            local_storage: ctx.origin_storage.read().clone(),
            indexed_db: ctx.origin_idb.read().clone(),
            cache_storage: ctx.origin_caches.read().clone(),
            history,
        };
        ProfileStore::new(dir).save(&prof)
    }

    pub fn evict_excess_js_sessions(&self, cap: usize) -> usize {
        let tabs: Vec<Arc<Mutex<Tab>>> = self.tabs.read().values().cloned().collect();
        let mut live: Vec<(u64, Arc<Mutex<Tab>>)> = tabs
            .into_iter()
            .filter_map(|t| {
                let g = t.lock();
                if g.live_js.is_some() {
                    Some((g.last_js_seq, Arc::clone(&t)))
                } else {
                    None
                }
            })
            .collect();
        if live.len() <= cap {
            return 0;
        }
        live.sort_by_key(|(seq, _)| *seq);
        let to_evict = live.len() - cap;
        let mut evicted = 0usize;
        for (_, t) in live.into_iter().take(to_evict) {
            if t.lock().evict_js() {
                evicted += 1;
            }
        }
        evicted
    }

    pub fn describe_dom_tree(&self, tab_id: &str, depth: i32) -> Result<serde_json::Value> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let url = t.url.clone();
        let doc = t.doc_ref()?;
        Ok(serialize_cdp_node(doc, doc.root(), &url, depth, 0))
    }

    pub fn screenshot_png(&self, tab_id: &str) -> Result<Vec<u8>> {
        self.screenshot_png_opts(tab_id, false)
    }

    pub fn screenshot_png_opts(&self, tab_id: &str, full_page: bool) -> Result<Vec<u8>> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let seq = self.tick_seq();
        let png = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.screenshot_png_opts(&profile, full_page)?
        };
        self.enforce_memory_budget();
        Ok(png)
    }

    pub fn print_to_pdf(&self, tab_id: &str) -> Result<Vec<u8>> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        t.render_pdf()
    }

    pub fn add_init_script(&self, tab_id: &str, source: String) -> Result<String> {
        let tab_arc = self.get_tab(tab_id)?;
        let id = format!("init-{}", &Uuid::new_v4().simple().to_string()[..8]);
        tab_arc.lock().init_scripts.push((id.clone(), source));
        Ok(id)
    }

    pub fn remove_init_script(&self, tab_id: &str, identifier: &str) -> Result<bool> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let before = t.init_scripts.len();
        t.init_scripts.retain(|(id, _)| id != identifier);
        Ok(t.init_scripts.len() < before)
    }

    pub fn response_body(&self, tab_id: &str, request_id: &str) -> Result<Option<StoredResponseBody>> {
        let tab_arc = self.get_tab(tab_id)?;
        let out = tab_arc.lock().get_response_body(request_id).cloned();
        Ok(out)
    }

    pub fn child_frames(&self, tab_id: &str) -> Result<Vec<(String, String)>> {
        Ok(self.get_tab(tab_id)?.lock().child_frames.clone())
    }

    pub fn child_frame_docs(&self, tab_id: &str) -> Result<Vec<ChildFrameData>> {
        Ok(self.get_tab(tab_id)?.lock().child_frame_docs.clone())
    }

    pub fn live_js_session_count(&self) -> usize {
        self.tabs
            .read()
            .values()
            .filter(|t| t.lock().live_js.is_some())
            .count()
    }

    pub fn storage_origin_counts(&self) -> (usize, usize, usize) {
        let Ok(ctx) = self.get_context("default") else {
            return (0, 0, 0);
        };
        let ls = ctx.origin_storage.read().len();
        let idb = ctx.origin_idb.read().len();
        let caches = ctx.origin_caches.read().len();
        (ls, idb, caches)
    }

    /// Polls live DOM (pumping timers/microtasks when a `LiveJsSession` is attached) until
    /// `selector`, `text`, and/or `url_contains` match or `timeout_ms` elapses.
    pub async fn wait_for(
        &self,
        tab_id: &str,
        selector: Option<&str>,
        text: Option<&str>,
        url_contains: Option<&str>,
        timeout_ms: u64,
        poll_ms: u64,
    ) -> Result<bool> {
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(timeout_ms.clamp(50, 30_000));
        let interval = std::time::Duration::from_millis(poll_ms.clamp(25, 1_000));
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let ctx = self.get_context(&ctx_id)?;

        loop {
            let has_live = tab_arc.lock().live_js.is_some();
            if has_live {
                let lt = Arc::clone(&tab_arc);
                if let Ok(Some(Ok((_, _, mut delta)))) = tokio::task::spawn_blocking(move || {
                    lt.lock()
                        .live_js
                        .as_ref()
                        .map(|s| s.evaluate("0".into(), true, 400, None, None))
                })
                .await
                {
                    let origin_after = origin_of(&delta.url);
                    let ls_snap = delta.local_storage.clone();
                    let idb_snap = delta.idb_data.take();
                    let cache_snap = delta.cache_data.take();
                    tab_arc.lock().apply_js_delta(delta, &ctx.cookies);
                    if let Some(ls) = ls_snap {
                        ctx.set_origin_storage(&origin_after, ls);
                    }
                    if let Some(idb) = idb_snap {
                        ctx.set_origin_idb(&origin_after, idb);
                    }
                    if let Some(cs) = cache_snap {
                        ctx.set_origin_caches(&origin_after, cs);
                    }
                }
            }

            let matched = {
                let mut t = tab_arc.lock();
                t.thaw_to_warm()?;
                let url_ok = url_contains
                    .map(|u| t.url.contains(u))
                    .unwrap_or(true);
                let doc = t.doc_ref()?;
                let sel_ok = selector
                    .map(|s| query_selector(doc, doc.root(), s).ok().flatten().is_some())
                    .unwrap_or(true);
                let text_ok = text
                    .map(|needle| {
                        let root = doc.body().unwrap_or_else(|| doc.root());
                        doc.inner_text(root).contains(needle)
                    })
                    .unwrap_or(true);
                url_ok && sel_ok && text_ok
            };
            if matched {
                return Ok(true);
            }
            if std::time::Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(interval).await;
        }
    }

    pub fn set_security_policy(&self, policy: SecurityPolicy) {
        self.config.write().security_policy = policy.clone();
        self.http.set_security_policy(policy);
    }

    pub fn security_policy(&self) -> SecurityPolicy {
        self.http.security_policy()
    }

    pub fn set_proxy(&self, proxy_url: Option<String>) -> Result<()> {
        let parsed = match proxy_url.as_deref().filter(|s| !s.is_empty()) {
            Some(p) => Some(ProxyConfig::parse(p)?),
            None => None,
        };
        self.config.write().proxy_url = proxy_url;
        self.http.set_proxy(parsed);
        Ok(())
    }

    pub fn set_blocked_urls(&self, patterns: Vec<String>) {
        self.http.set_blocked_urls(patterns);
    }

    pub fn set_cache_disabled(&self, disabled: bool) {
        self.http.set_cache_disabled(disabled);
    }

    pub fn set_dialog_policy(&self, accept: bool, prompt_reply: Option<String>) {
        let mut cfg = self.config.write();
        cfg.js_options.dialog_accept = accept;
        cfg.js_options.dialog_prompt_reply = prompt_reply;
    }

    pub fn screenshot_svg(&self, tab_id: &str) -> Result<String> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let seq = self.tick_seq();
        let svg = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.screenshot_svg(&profile)?
        };
        self.enforce_memory_budget();
        Ok(svg)
    }

    pub fn set_device_metrics(&self, tab_id: &str, width: u32, height: u32, dsf: f32, mobile: bool) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let base = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        let mut p = t.profile_override.clone().unwrap_or(base);
        p.viewport.width = width.max(120);
        p.viewport.height = height.max(120);
        p.viewport.device_scale_factor = dsf.max(1.0);
        p.viewport.is_mobile = mobile;
        t.profile_override = Some(p);
        t.demote_to_warm();
        Ok(())
    }

    pub fn set_user_agent(&self, tab_id: &str, ua: String, accept_lang: Option<String>, platform: Option<String>) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let base = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        let mut p = t.profile_override.clone().unwrap_or(base);
        p.user_agent = ua;
        if let Some(al) = accept_lang {
            p.accept_language = al;
        }
        if let Some(pl) = platform {
            p.platform = pl;
        }
        t.profile_override = Some(p);
        Ok(())
    }

    pub fn set_extra_headers(&self, tab_id: &str, headers: Vec<(String, String)>) -> Result<()> {
        let tab_arc = self.get_tab(tab_id)?;
        tab_arc.lock().extra_headers = headers;
        Ok(())
    }

    pub fn get_cookies(&self, tab_id: Option<&str>, urls: Option<&[String]>) -> Result<Vec<Cookie>> {
        let ctx_id = if let Some(tid) = tab_id {
            self.get_tab(tid)?.lock().context_id.clone()
        } else {
            "default".into()
        };
        Ok(self.get_context(&ctx_id)?.cookies.list(urls))
    }

    pub fn set_cookie(&self, tab_id: Option<&str>, cookie: Cookie) -> Result<()> {
        let ctx_id = if let Some(tid) = tab_id {
            self.get_tab(tid)?.lock().context_id.clone()
        } else {
            "default".into()
        };
        self.get_context(&ctx_id)?.cookies.set_cookie(cookie);
        Ok(())
    }

    pub fn delete_cookies(&self, tab_id: Option<&str>, name: &str, domain: Option<&str>) -> Result<()> {
        let ctx_id = if let Some(tid) = tab_id {
            self.get_tab(tid)?.lock().context_id.clone()
        } else {
            "default".into()
        };
        self.get_context(&ctx_id)?.cookies.delete(name, domain);
        Ok(())
    }

    pub fn clear_cookies(&self, tab_id: Option<&str>) -> Result<()> {
        let ctx_id = if let Some(tid) = tab_id {
            self.get_tab(tid)?.lock().context_id.clone()
        } else {
            "default".into()
        };
        self.get_context(&ctx_id)?.cookies.clear();
        Ok(())
    }

    pub fn network_log(&self, tab_id: &str) -> Result<Vec<NetworkEntry>> {
        Ok(self.get_tab(tab_id)?.lock().network_log.iter().cloned().collect())
    }

    pub fn console_log(&self, tab_id: &str) -> Result<Vec<ConsoleEntry>> {
        Ok(self.get_tab(tab_id)?.lock().console_log.iter().cloned().collect())
    }

    pub fn last_response_body(&self, tab_id: &str) -> Result<String> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        if let Some(body) = &t.last_response_body {
            return Ok(body.clone());
        }
        let doc = t.doc_ref()?;
        Ok(doc.outer_html(doc.root()))
    }

    pub fn add_network_rule(&self, rule: ResourceRule) {
        self.http.add_rule(rule);
    }

    pub fn list_network_rules(&self) -> Vec<ResourceRule> {
        self.http.list_rules()
    }

    pub fn clear_network_rules(&self) {
        self.http.clear_rules();
    }

    pub fn freeze_tab(&self, tab_id: &str) -> Result<TabInfo> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        t.freeze();
        Ok(t.info())
    }

    pub fn thaw_tab(&self, tab_id: &str) -> Result<TabInfo> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        t.thaw_to_warm()?;
        Ok(t.info())
    }

    /// Freezes all tabs except the N most recently active tabs.
    pub fn freeze_idle(&self, keep_active: usize) -> usize {
        let tabs: Vec<Arc<Mutex<Tab>>> = self.tabs.read().values().cloned().collect();
        let mut ranked: Vec<(u64, Arc<Mutex<Tab>>)> = tabs
            .into_iter()
            .map(|t| {
                let seq = t.lock().last_touched_seq;
                (seq, t)
            })
            .collect();
        ranked.sort_by_key(|a| std::cmp::Reverse(a.0));

        let mut frozen = 0usize;
        for (_, tab) in ranked.into_iter().skip(keep_active) {
            if tab.lock().freeze() {
                frozen += 1;
            }
        }
        frozen
    }

    /// Escalates a specific tab through the Hybrid Chromium Bridge and ingests the Blink-rendered DOM.
    pub async fn escalate_tab(&self, tab_id: &str) -> Result<TabInfo> {
        let bridge = self.bridge.as_ref().ok_or_else(|| {
            NeroError::Bridge(
                "no --chromium-bridge ws:// endpoint configured; running pure native Nero engine".into(),
            )
        })?;
        let tab_arc = self.get_tab(tab_id)?;
        let (url, ctx_id) = {
            let t = tab_arc.lock();
            (t.url.clone(), t.context_id.clone())
        };
        let ctx = self.get_context(&ctx_id)?;
        let cookies = ctx.cookies.list(None);
        let (_target_id, rendered_html) = bridge.escalate_and_render(&url, &cookies).await?;
        let profile = ctx.profile.read().clone();
        let info = {
            let mut t = tab_arc.lock();
            t.load_html(url, &rendered_html, Vec::new(), false, false, &profile, &ctx.cookies);
            t.escalated = true;
            t.info()
        };
        Ok(info)
    }

    pub fn set_budget_mb(&self, mb: usize) {
        self.config.write().budget = MemoryBudget::with_max_mb(mb);
        self.enforce_memory_budget();
    }

    /// Automatic 3-Tier Memory Budget Enforcer:
    /// Keeps Hot tabs <= `max_hot_tabs`, Warm tabs <= `max_warm_tabs`, and aggressively
    /// compresses LRU tabs via LZ4 whenever live RSS or accounted bytes cross watermarks.
    pub fn enforce_memory_budget(&self) {
        let budget = self.config.read().budget;
        let tabs: Vec<Arc<Mutex<Tab>>> = self.tabs.read().values().cloned().collect();
        if tabs.is_empty() {
            return;
        }

        let mut hot: Vec<(u64, usize, Arc<Mutex<Tab>>)> = Vec::new();
        let mut warm: Vec<(u64, usize, Arc<Mutex<Tab>>)> = Vec::new();
        let mut accounted = 0usize;
        let mut hot_bytes = 0usize;
        let mut warm_bytes = 0usize;

        for t in tabs {
            let guard = t.lock();
            let mb = guard.memory_bytes();
            accounted += mb;
            match guard.tier() {
                TabTier::Hot => {
                    hot_bytes += mb;
                    hot.push((guard.last_touched_seq, mb, Arc::clone(&t)));
                }
                TabTier::Warm => {
                    warm_bytes += mb;
                    warm.push((guard.last_touched_seq, mb, Arc::clone(&t)));
                }
                _ => {}
            }
        }

        let sys_rss = SystemMemory::sample().rss_bytes;
        let pressure = budget.classify(sys_rss.max(accounted));

        let (hot_limit, hot_byte_cap) = match pressure {
            MemoryPressure::Normal => (budget.max_hot_tabs, budget.max_bytes / 6),
            MemoryPressure::Soft => (budget.max_hot_tabs / 2, budget.max_bytes / 8),
            MemoryPressure::Hard => (8, budget.max_bytes / 12),
            MemoryPressure::Critical => (2, budget.max_bytes / 20),
        };
        let (warm_limit, warm_byte_cap) = match pressure {
            MemoryPressure::Normal => (budget.max_warm_tabs, budget.max_bytes / 4),
            MemoryPressure::Soft => (budget.max_warm_tabs / 2, budget.max_bytes / 6),
            MemoryPressure::Hard => (32, budget.max_bytes / 10),
            MemoryPressure::Critical => (4, budget.max_bytes / 16),
        };

        // Demote oldest Hot tabs to Warm when exceeding count OR byte caps
        if hot.len() > hot_limit || (hot.len() > 1 && hot_bytes > hot_byte_cap) {
            hot.sort_by_key(|(seq, _, _)| *seq);
            let mut remaining = hot.len();
            for (seq, prev_bytes, t) in hot {
                if remaining <= hot_limit && (remaining <= 1 || hot_bytes <= hot_byte_cap) {
                    break;
                }
                let mut g = t.lock();
                if g.demote_to_warm() {
                    let new_bytes = g.memory_bytes();
                    drop(g);
                    hot_bytes = hot_bytes.saturating_sub(prev_bytes);
                    warm_bytes += new_bytes;
                    remaining -= 1;
                    warm.push((seq, new_bytes, t));
                }
            }
        }

        // Freeze oldest Warm tabs into compact LZ4 blocks when exceeding count OR byte caps
        if warm.len() > warm_limit || (warm.len() > 1 && warm_bytes > warm_byte_cap) {
            warm.sort_by_key(|(seq, _, _)| *seq);
            let mut remaining = warm.len();
            for (_, prev_bytes, t) in warm {
                if remaining <= warm_limit && (remaining <= 1 || warm_bytes <= warm_byte_cap) {
                    break;
                }
                if t.lock().freeze() {
                    warm_bytes = warm_bytes.saturating_sub(prev_bytes);
                    remaining -= 1;
                }
            }
        }

        // Reclaim live JS sessions & auxiliary caches automatically under pressure
        let js_cap = match pressure {
            MemoryPressure::Normal => self.config.read().max_live_js_sessions,
            MemoryPressure::Soft => (self.config.read().max_live_js_sessions / 2).max(2),
            MemoryPressure::Hard => 2,
            MemoryPressure::Critical => 0,
        };
        self.evict_excess_js_sessions(js_cap);
        if matches!(pressure, MemoryPressure::Hard | MemoryPressure::Critical) {
            self.http.cache.clear();
            SharedStylesheetCache::global().clear();
            if pressure == MemoryPressure::Critical {
                self.image_cache.clear();
            }
        }
    }

    pub fn memory_report(&self) -> MemoryReport {
        let budget = self.config.read().budget;
        let tabs: Vec<Arc<Mutex<Tab>>> = self.tabs.read().values().cloned().collect();

        let mut hot = 0;
        let mut warm = 0;
        let mut frozen = 0;
        let mut escalated = 0;
        let mut bytes = 0;

        for t in tabs {
            let guard = t.lock();
            bytes += guard.memory_bytes();
            match guard.tier() {
                TabTier::Hot => hot += 1,
                TabTier::Warm => warm += 1,
                TabTier::Frozen => frozen += 1,
                TabTier::Escalated => escalated += 1,
            }
        }

        MemoryReport::build(
            &budget,
            hot,
            warm,
            frozen,
            escalated,
            bytes,
            SharedStylesheetCache::global().len(),
            self.http.cache.len(),
        )
    }
}

fn extract_utf8_snippet(text: &str, byte_hint: usize, max_chars: usize) -> String {
    let mut start = byte_hint.saturating_sub(60).min(text.len());
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    text[start..].chars().take(max_chars).collect()
}

fn detect_meta_refresh(html: &str) -> Option<String> {
    let mut end = html.len().min(4096);
    while end > 0 && !html.is_char_boundary(end) {
        end -= 1;
    }
    let head_slice = &html[..end];
    let doc = parse_html(head_slice);
    for id in doc.descendants(doc.root()) {
        let n = doc.node(id);
        if n.kind == nero_dom::NodeKind::Element
            && n.tag == nero_core::sym::META
            && doc
                .get_attr_str(id, "http-equiv")
                .map(|v| v.eq_ignore_ascii_case("refresh"))
                .unwrap_or(false)
        {
            if let Some(content) = doc.get_attr(id, nero_core::sym::CONTENT) {
                let lower = content.to_ascii_lowercase();
                if let Some(idx) = lower.find("url=") {
                    let delay_part = content[..idx].trim().trim_end_matches(';').trim();
                    let delay: f32 = delay_part.parse().unwrap_or(0.0);
                    if delay <= 5.0 {
                        let target = content[idx + 4..].trim().trim_matches(['\'', '"']);
                        if !target.is_empty() {
                            return Some(target.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

fn serialize_cdp_node(
    doc: &nero_dom::Document,
    id: NodeId,
    url: &str,
    depth: i32,
    cur_depth: usize,
) -> serde_json::Value {
    let n = doc.node(id);
    let (node_type, node_name, local_name, node_value) = match n.kind {
        nero_dom::NodeKind::Document => (9, "#document".to_string(), "".to_string(), "".to_string()),
        nero_dom::NodeKind::Element => (
            1,
            n.tag.as_str().to_ascii_uppercase(),
            n.tag.as_str().to_string(),
            "".to_string(),
        ),
        nero_dom::NodeKind::Text => (3, "#text".to_string(), "".to_string(), doc.node_text(id).to_string()),
        nero_dom::NodeKind::Comment => (8, "#comment".to_string(), "".to_string(), doc.node_text(id).to_string()),
        nero_dom::NodeKind::Doctype => (10, doc.node_text(id).to_string(), "".to_string(), "".to_string()),
    };

    let mut attributes = Vec::new();
    if n.kind == nero_dom::NodeKind::Element {
        for (k, v) in doc.attrs_iter(id) {
            attributes.push(k.as_str().to_string());
            attributes.push(v.to_string());
        }
    }

    let child_count = doc.children(id).count();
    let children: Option<Vec<serde_json::Value>> = if depth != 0 && cur_depth < 64 {
        let next_depth = if depth < 0 { -1 } else { depth - 1 };
        Some(
            doc.children(id)
                .map(|c| serialize_cdp_node(doc, c, url, next_depth, cur_depth + 1))
                .collect(),
        )
    } else {
        None
    };

    let mut obj = serde_json::json!({
        "nodeId": id.0 + 1,
        "backendNodeId": id.0,
        "nodeType": node_type,
        "nodeName": node_name,
        "localName": local_name,
        "nodeValue": node_value,
        "childNodeCount": child_count,
    });
    if !attributes.is_empty() {
        obj["attributes"] = serde_json::json!(attributes);
    }
    if n.kind == nero_dom::NodeKind::Document {
        obj["documentURL"] = serde_json::json!(url);
        obj["baseURL"] = serde_json::json!(url);
    }
    if let Some(ch) = children {
        obj["children"] = serde_json::json!(ch);
    }
    obj
}

struct FleetJsNetHandler {
    handle: tokio::runtime::Handle,
    http: Arc<HttpClient>,
    ws_hub: Arc<WsHub>,
    security_policy: SecurityPolicy,
    profile: BrowserProfile,
    cookies: Arc<CookieJar>,
    extra_headers: Vec<(String, String)>,
    events: broadcast::Sender<BrowserEvent>,
    tab_id: String,
    req_counter: Arc<std::sync::atomic::AtomicU64>,
    recorded: Arc<Mutex<Vec<(NetworkEntry, StoredResponseBody)>>>,
}

impl JsNetHandler for FleetJsNetHandler {
    fn fetch(&self, req: JsNetRequest) -> std::result::Result<JsNetResponse, String> {
        let rtype = if req.is_xhr {
            ResourceType::Xhr
        } else {
            ResourceType::Fetch
        };
        let req_id = format!("req-{}", self.req_counter.fetch_add(1, Ordering::Relaxed));
        let mut f_req = FetchRequest::get(&req.url)
            .with_type(rtype)
            .with_method(&req.method);
        f_req.headers = req.headers.clone();
        f_req.body = req.body;
        f_req.timeout = std::time::Duration::from_secs(15);

        let _ = self.events.send(BrowserEvent::NetworkRequestWillBeSent {
            tab_id: self.tab_id.clone(),
            request_id: req_id.clone(),
            url: f_req.url.clone(),
            method: f_req.method.clone(),
            headers: req.headers.into_iter().collect(),
            resource_type: rtype.as_cdp_str().into(),
        });

        match self
            .handle
            .block_on(self.http.fetch(&f_req, &self.profile, &self.cookies, &self.extra_headers))
        {
            Ok(resp) => {
                let resp_map: HashMap<String, String> = resp.headers.iter().cloned().collect();
                let _ = self.events.send(BrowserEvent::NetworkResponseReceived {
                    tab_id: self.tab_id.clone(),
                    request_id: req_id.clone(),
                    url: resp.final_url.clone(),
                    status: resp.status,
                    mime_type: resp.content_type.clone(),
                    protocol: resp.protocol.clone(),
                    remote_ip: resp.remote_ip.clone(),
                    headers: resp_map.clone(),
                    resource_type: rtype.as_cdp_str().into(),
                });
                let _ = self.events.send(BrowserEvent::NetworkLoadingFinished {
                    tab_id: self.tab_id.clone(),
                    request_id: req_id.clone(),
                    encoded_bytes: resp.body.len(),
                });
                let entry = NetworkEntry {
                    request_id: req_id,
                    url: resp.final_url.clone(),
                    method: f_req.method,
                    status: resp.status,
                    mime_type: resp.content_type.clone(),
                    timing_ms: resp.timing_ms,
                    encoded_bytes: resp.body.len(),
                    from_cache: resp.from_cache,
                    resource_type: rtype.as_cdp_str().into(),
                    protocol: resp.protocol,
                    remote_ip: resp.remote_ip,
                    headers: HashMap::new(),
                    response_headers: resp_map,
                };
                let stored =
                    StoredResponseBody::from_bytes(resp.body.clone(), resp.content_type.clone());
                self.recorded.lock().push((entry, stored));
                Ok(JsNetResponse {
                    url: resp.final_url,
                    status: resp.status,
                    status_text: status_reason(resp.status).into(),
                    headers: resp.headers,
                    body: resp.body.to_vec(),
                })
            }
            Err(e) => {
                let msg = e.to_string();
                let _ = self.events.send(BrowserEvent::NetworkLoadingFailed {
                    tab_id: self.tab_id.clone(),
                    request_id: req_id,
                    error_text: msg.clone(),
                    resource_type: rtype.as_cdp_str().into(),
                });
                Err(msg)
            }
        }
    }

    fn ws_open(&self, url: &str) -> std::result::Result<u64, String> {
        self.ws_hub.open(url, &self.security_policy, &self.handle)
    }

    fn ws_send(&self, id: u64, data: &str, is_binary: bool) -> std::result::Result<(), String> {
        self.ws_hub.send(id, data, is_binary)
    }

    fn ws_poll(&self, id: u64) -> serde_json::Value {
        serde_json::to_value(self.ws_hub.poll(id)).unwrap_or_else(|_| {
            serde_json::json!({ "ready_state": 3, "messages": [], "close_code": 1006, "close_reason": "", "error": null })
        })
    }

    fn ws_close(&self, id: u64) {
        self.ws_hub.close(id);
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}
