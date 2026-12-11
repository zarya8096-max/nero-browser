use crate::bridge::ChromiumBridge;
use crate::tab::{ActionResult, AgentAction, HistoryEntry, Tab, TabInfo, TabPayload, TabTier};
use nero_ax::{
    detect_access_gate, extract_article, extract_page_images, AXNode, AgentSnapshot, Article,
    GateReport, PageExtract, PageImage, SnapshotMode,
};
use nero_core::{
    BrowserProfile, MemoryBudget, MemoryPressure, MemoryReport, NeroError, Result, SystemMemory,
};
use nero_dom::{parse_html, NodeId};
use nero_js::{ConsoleEntry, EvalResult};
use nero_layout::BoxModel;
use nero_net::{
    fetch_image_for_view, search_web, search_web_images, BoundedImageCache, Cookie, CookieJar,
    FetchRequest, HttpClient, ImageSearchResult, NetworkEntry, ResourceRule, ViewedImage,
    WebSearchResult,
};
use nero_style::{query_selector, query_selector_all, SharedStylesheetCache};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Semaphore;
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
    pub chromium_bridge_ws: Option<String>,
}

impl Default for FleetConfig {
    fn default() -> Self {
        Self {
            budget: MemoryBudget::default(),
            default_profile: BrowserProfile::default(),
            run_inline_scripts: true,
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
    pub profile: RwLock<BrowserProfile>,
    pub extra_headers: RwLock<Vec<(String, String)>>,
}

impl BrowserContext {
    pub fn new(id: String, profile: BrowserProfile) -> Self {
        Self {
            id,
            cookies: Arc::new(CookieJar::new()),
            profile: RwLock::new(profile),
            extra_headers: RwLock::new(Vec::new()),
        }
    }
}

/// Hyper-dense multi-thousand-tab Browser Fleet Manager with automatic 3-tier memory lifecycle
/// (Hot → Warm → LZ4 Frozen) and hard RAM budget enforcement strictly under 1 GB.
pub struct BrowserFleet {
    pub config: RwLock<FleetConfig>,
    pub http: Arc<HttpClient>,
    pub image_cache: Arc<BoundedImageCache>,
    pub bridge: Option<Arc<ChromiumBridge>>,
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
        let mut contexts = HashMap::new();
        contexts.insert("default".into(), default_ctx);

        let bridge = config
            .chromium_bridge_ws
            .as_ref()
            .map(|ws| Arc::new(ChromiumBridge::new(ws.clone())));

        Arc::new(Self {
            config: RwLock::new(config),
            http: Arc::new(HttpClient::new()),
            image_cache: Arc::new(BoundedImageCache::default()),
            bridge,
            contexts: RwLock::new(contexts),
            tabs: RwLock::new(HashMap::with_capacity(2048)),
            clock: AtomicU64::new(1),
            req_counter: AtomicU64::new(1),
        })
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
        let tab = Arc::new(Mutex::new(Tab::new(tab_id.clone(), ctx_id, seq)));
        self.tabs.write().insert(tab_id.clone(), Arc::clone(&tab));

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
        let (ctx_id, tab_extra, profile_override) = {
            let t = tab_arc.lock();
            (
                t.context_id.clone(),
                t.extra_headers.clone(),
                t.profile_override.clone(),
            )
        };
        let ctx = self.get_context(&ctx_id)?;
        let profile = profile_override.unwrap_or_else(|| ctx.profile.read().clone());
        let mut headers = ctx.extra_headers.read().clone();
        headers.extend(tab_extra);

        let mut resp = self
            .http
            .fetch(&req, &profile, &ctx.cookies, &headers)
            .await?;

        // Follow instant `<meta http-equiv="refresh" content="0;url=...">` redirects like Chromium
        for _ in 0..3 {
            let html_probe = resp.text();
            if let Some(next_href) = detect_meta_refresh(&html_probe) {
                if let Ok(base) = url::Url::parse(&resp.final_url) {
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

        let html = resp.text();
        let req_id = format!("req-{}", self.req_counter.fetch_add(1, Ordering::Relaxed));
        let net_entry = NetworkEntry {
            request_id: req_id,
            url: resp.final_url.clone(),
            method: req_method,
            status: resp.status,
            mime_type: resp.content_type.clone(),
            timing_ms: resp.timing_ms,
            encoded_bytes: resp.body.len(),
            from_cache: resp.from_cache,
            headers: HashMap::new(),
            response_headers: resp.headers.into_iter().collect(),
        };

        let run_js = self.config.read().run_inline_scripts;
        let seq = self.tick_seq();
        let info = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.push_network(net_entry);
            t.load_html(
                resp.final_url,
                &html,
                Vec::new(),
                push_history,
                run_js,
                &profile,
                &ctx.cookies,
            );
            t.last_response_body = if html.len() <= 256 * 1024 {
                Some(html)
            } else {
                None
            };
            t.info()
        };

        self.enforce_memory_budget();
        Ok(info)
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
        let seq = self.tick_seq();
        let mut t = tab_arc.lock();
        t.last_touched_seq = seq;
        t.eval_js(expression, &profile, &ctx.cookies)
    }

    pub async fn act(&self, tab_id: &str, action: AgentAction) -> Result<ActionResult> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let ctx = self.get_context(&ctx_id)?;
        let profile = ctx.profile.read().clone();
        let seq = self.tick_seq();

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
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let mut t = tab_arc.lock();
        t.ensure_hot(&profile)?;
        let TabPayload::Hot(h) = &t.payload else {
            unreachable!()
        };
        h.styles
            .get(node)
            .map(|s| s.to_cdp_properties())
            .ok_or(NeroError::NodeNotFound(node.0))
    }

    pub fn describe_dom_tree(&self, tab_id: &str, depth: i32) -> Result<serde_json::Value> {
        let tab_arc = self.get_tab(tab_id)?;
        let mut t = tab_arc.lock();
        let url = t.url.clone();
        let doc = t.doc_ref()?;
        Ok(serialize_cdp_node(doc, doc.root(), &url, depth, 0))
    }

    pub fn screenshot_png(&self, tab_id: &str) -> Result<Vec<u8>> {
        let tab_arc = self.get_tab(tab_id)?;
        let ctx_id = tab_arc.lock().context_id.clone();
        let profile = self.get_context(&ctx_id)?.profile.read().clone();
        let seq = self.tick_seq();
        let png = {
            let mut t = tab_arc.lock();
            t.last_touched_seq = seq;
            t.screenshot_png(&profile)?
        };
        self.enforce_memory_budget();
        Ok(png)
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

        // Reclaim auxiliary caches automatically under Hard/Critical pressure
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
