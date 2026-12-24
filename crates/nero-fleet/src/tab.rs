use crate::events::StoredResponseBody;
use nero_ax::{extract_page, AXTree, AgentSnapshot, PageExtract, SnapshotMode};
use nero_core::{sym, BrowserProfile, NeroError, Result};
use nero_dom::{parse_html, Document, NodeId, NodeKind};
use nero_js::{
    ConsoleEntry, EvalResult, JsDialog, JsHostState, JsNetHandler, JsOptions, JsRuntime,
    JsSessionDelta, LiveJsSession, ScriptEntry,
};
use nero_layout::{render_pdf, render_png_with_options, render_svg, LayoutTree};
use nero_net::{encode_multipart_form, CookieJar, NetworkEntry};
use nero_style::{query_selector, StyleEngine, StyleTree, Stylesheet};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use url::Url;

const MAX_CONSOLE_ENTRIES: usize = 128;
const MAX_NETWORK_ENTRIES: usize = 128;
const MAX_HISTORY_ENTRIES: usize = 32;
const MAX_RESPONSE_BODIES: usize = 48;
const MAX_RESPONSE_BODY_TOTAL_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct ResponseBodyCache {
    pub map: HashMap<String, StoredResponseBody>,
    pub order: VecDeque<String>,
    pub total_bytes: usize,
}

impl ResponseBodyCache {
    pub fn insert(&mut self, request_id: String, item: StoredResponseBody) {
        let sz = item.body.len();
        if sz > MAX_RESPONSE_BODY_TOTAL_BYTES / 2 {
            return;
        }
        if let Some(prev) = self.map.remove(&request_id) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.body.len());
        }
        while (self.map.len() >= MAX_RESPONSE_BODIES
            || self.total_bytes + sz > MAX_RESPONSE_BODY_TOTAL_BYTES)
            && !self.order.is_empty()
        {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(ev) = self.map.remove(&oldest) {
                    self.total_bytes = self.total_bytes.saturating_sub(ev.body.len());
                }
            }
        }
        self.total_bytes += sz;
        self.order.push_back(request_id.clone());
        self.map.insert(request_id, item);
    }

    pub fn get(&self, request_id: &str) -> Option<&StoredResponseBody> {
        self.map.get(request_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabTier {
    /// Unpacked Arena DOM + computed StyleTree + LayoutTree + AXTree.
    Hot,
    /// Compact Arena DOM only; StyleTree/LayoutTree/AXTree evicted and rebuilt on demand.
    Warm,
    /// Entire DOM serialized & LZ4-compressed (~2–12 KB); auto-thaws transparently in <1ms.
    Frozen,
    /// Hydrated/escalated through external Chromium CDP bridge.
    Escalated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: u32,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChildFrameData {
    pub id: String,
    pub url: String,
    pub origin: String,
    pub title: String,
    pub html: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: String,
    pub context_id: String,
    pub url: String,
    pub title: String,
    pub tier: TabTier,
    pub node_count: usize,
    pub memory_bytes: usize,
    pub interactive_refs: usize,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub last_touched_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum AgentAction {
    Click {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
    },
    Type {
        target: String,
        text: String,
        #[serde(default = "default_true")]
        clear: bool,
    },
    Select {
        target: String,
        value: String,
    },
    Press {
        key: String,
    },
    Scroll {
        #[serde(default)]
        x: f32,
        #[serde(default)]
        y: f32,
    },
    Focus {
        target: String,
    },
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct FormSubmission {
    pub url: String,
    pub method: String,
    pub content_type: Option<String>,
    pub body: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResult {
    pub ok: bool,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navigate_to: Option<String>,
    #[serde(skip)]
    pub pending_submit: Option<FormSubmission>,
}

pub struct HotPayload {
    pub doc: Document,
    pub styles: StyleTree,
    pub layout: LayoutTree,
    pub ax: AXTree,
    pub external_sheets: Vec<Arc<Stylesheet>>,
}

pub struct WarmPayload {
    pub doc: Document,
    pub external_sheets: Vec<Arc<Stylesheet>>,
}

/// Compact 3-tier tab payload. Boxing `Hot` and `Warm` shrinks every `Frozen` tab struct
/// by ~390 bytes (~4 MB saved per 10,000 frozen tabs).
pub enum TabPayload {
    Hot(Box<HotPayload>),
    Warm(Box<WarmPayload>),
    Frozen {
        compressed_dom: Box<[u8]>,
        raw_dom_bytes: usize,
        node_count: usize,
        external_sheets: Vec<Arc<Stylesheet>>,
    },
}

pub struct Tab {
    pub id: String,
    pub context_id: String,
    pub url: String,
    pub title: String,
    pub payload: TabPayload,
    pub history: Vec<HistoryEntry>,
    pub history_index: usize,
    pub next_history_id: u32,
    pub local_storage: HashMap<String, String>,
    pub session_storage: HashMap<String, String>,
    pub console_log: VecDeque<ConsoleEntry>,
    pub network_log: VecDeque<NetworkEntry>,
    pub extra_headers: Vec<(String, String)>,
    pub profile_override: Option<BrowserProfile>,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub last_touched_seq: u64,
    pub escalated: bool,
    pub last_response_body: Option<String>,
    pub response_bodies: Option<Box<ResponseBodyCache>>,
    pub init_scripts: Vec<(String, String)>,
    pub dialogs: Vec<JsDialog>,
    pub child_frames: Vec<(String, String)>,
    pub child_frame_docs: Vec<ChildFrameData>,
    pub live_js: Option<LiveJsSession>,
    pub js_bindings: Vec<String>,
    pub last_js_seq: u64,
}

impl Tab {
    pub fn new(id: String, context_id: String, seq: u64) -> Self {
        let doc = parse_html("<!DOCTYPE html><html><head><title></title></head><body></body></html>");
        Self {
            id,
            context_id,
            url: "about:blank".into(),
            title: String::new(),
            payload: TabPayload::Warm(Box::new(WarmPayload {
                doc,
                external_sheets: Vec::new(),
            })),
            history: vec![HistoryEntry {
                id: 1,
                url: "about:blank".into(),
                title: String::new(),
            }],
            history_index: 0,
            next_history_id: 2,
            local_storage: HashMap::new(),
            session_storage: HashMap::new(),
            console_log: VecDeque::new(),
            network_log: VecDeque::new(),
            extra_headers: Vec::new(),
            profile_override: None,
            scroll_x: 0.0,
            scroll_y: 0.0,
            last_touched_seq: seq,
            escalated: false,
            last_response_body: None,
            response_bodies: None,
            init_scripts: Vec::new(),
            dialogs: Vec::new(),
            child_frames: Vec::new(),
            child_frame_docs: Vec::new(),
            live_js: None,
            js_bindings: Vec::new(),
            last_js_seq: 0,
        }
    }

    pub fn evict_js(&mut self) -> bool {
        self.live_js.take().is_some()
    }

    pub fn apply_js_delta(&mut self, delta: JsSessionDelta, cookies: &CookieJar) -> Vec<(String, String)> {
        self.url = delta.url.clone();
        self.scroll_x = delta.scroll_x;
        self.scroll_y = delta.scroll_y;
        if let Some(ls) = delta.local_storage {
            self.local_storage = ls;
        }
        if let Some(ss) = delta.session_storage {
            self.session_storage = ss;
        }
        if let Ok(parsed_url) = Url::parse(&self.url) {
            for sc in &delta.set_cookies {
                cookies.parse_set_cookie(&parsed_url, sc);
            }
        }
        for c in delta.console {
            self.push_console(c);
        }
        self.dialogs.extend(delta.dialogs);
        if let Some(new_doc) = delta.doc {
            let sheets = self.external_sheets_cloned();
            self.replace_loaded_doc(new_doc, sheets);
        }
        if !delta.history_urls.is_empty() && delta.history_urls.len() != self.history.len() {
            let new_urls = delta.history_urls;
            self.history = new_urls
                .into_iter()
                .enumerate()
                .map(|(i, u)| HistoryEntry {
                    id: (i + 1) as u32,
                    url: u,
                    title: self.title.clone(),
                })
                .collect();
            self.next_history_id = self.history.len() as u32 + 1;
            self.history_index = delta.history_index.min(self.history.len().saturating_sub(1));
        }
        delta.bindings
    }

    pub fn tier(&self) -> TabTier {
        if self.escalated {
            return TabTier::Escalated;
        }
        match &self.payload {
            TabPayload::Hot(_) => TabTier::Hot,
            TabPayload::Warm(_) => TabTier::Warm,
            TabPayload::Frozen { .. } => TabTier::Frozen,
        }
    }

    pub fn node_count(&self) -> usize {
        match &self.payload {
            TabPayload::Hot(h) => h.doc.node_count(),
            TabPayload::Warm(w) => w.doc.node_count(),
            TabPayload::Frozen { node_count, .. } => *node_count,
        }
    }

    pub fn interactive_ref_count(&self) -> usize {
        match &self.payload {
            TabPayload::Hot(h) => h.ax.refs.len(),
            _ => 0,
        }
    }

    pub fn info(&self) -> TabInfo {
        TabInfo {
            id: self.id.clone(),
            context_id: self.context_id.clone(),
            url: self.url.clone(),
            title: self.title.clone(),
            tier: self.tier(),
            node_count: self.node_count(),
            memory_bytes: self.memory_bytes(),
            interactive_refs: self.interactive_ref_count(),
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
            last_touched_seq: self.last_touched_seq,
        }
    }

    pub fn memory_bytes(&self) -> usize {
        let base = std::mem::size_of::<Tab>()
            + self.id.capacity()
            + self.context_id.capacity()
            + self.url.capacity()
            + self.title.capacity()
            + self.history.capacity() * 64
            + self.local_storage.len() * 64
            + self.session_storage.len() * 64
            + self.console_log.len() * 96
            + self.network_log.len() * 256
            + self.last_response_body.as_ref().map(|b| b.capacity()).unwrap_or(0)
            + self.response_bodies.as_ref().map(|c| c.total_bytes).unwrap_or(0);

        let payload_bytes = match &self.payload {
            TabPayload::Hot(h) => {
                std::mem::size_of::<HotPayload>()
                    + h.doc.memory_bytes()
                    + h.styles.memory_bytes()
                    + h.layout.memory_bytes()
                    + h.ax.memory_bytes()
            }
            TabPayload::Warm(w) => std::mem::size_of::<WarmPayload>() + w.doc.memory_bytes(),
            TabPayload::Frozen { compressed_dom, .. } => compressed_dom.len(),
        };

        base + payload_bytes
    }

    /// Loads HTML into the tab (leaving it in Warm tier to minimize burst memory usage).
    #[allow(clippy::too_many_arguments)]
    pub fn load_html(
        &mut self,
        url: String,
        html: &str,
        external_sheets: Vec<Arc<Stylesheet>>,
        push_history: bool,
        run_inline_scripts: bool,
        profile: &BrowserProfile,
        cookies: &CookieJar,
    ) {
        let mut doc = parse_html(html);
        doc.shrink_to_fit();
        self.url = url.clone();
        self.title = doc.title();

        // Execute safe inline scripts in one shared QuickJS-NG session while keeping 0 idle JS RAM
        if run_inline_scripts {
            let scripts: Vec<ScriptEntry> = collect_inline_scripts(&doc);
            let init: Vec<String> = self.init_scripts.iter().map(|(_, s)| s.clone()).collect();
            if !scripts.is_empty() || !init.is_empty() {
                let cookies_hdr = Url::parse(&self.url)
                    .map(|u| cookies.cookie_header_for(&u, false))
                    .unwrap_or_default();
                let mut host = JsHostState {
                    doc: &mut doc,
                    url: &mut self.url,
                    profile,
                    local_storage: &mut self.local_storage,
                    session_storage: &mut self.session_storage,
                    cookies_header: cookies_hdr,
                    set_cookies: Vec::new(),
                    console: Vec::new(),
                    navigated_to: None,
                    dialogs: Vec::new(),
                    external_sheets: external_sheets.clone(),
                    net_handler: None,
                    options: JsOptions::default(),
                    scroll_x: self.scroll_x,
                    scroll_y: self.scroll_y,
                    history_urls: self.history.iter().map(|h| h.url.clone()).collect(),
                    history_index: self.history_index,
                };
                let report = JsRuntime::run_scripts(&mut host, &init, &scripts, true);
                let set_cookies = std::mem::take(&mut host.set_cookies);
                let sx = host.scroll_x;
                let sy = host.scroll_y;
                drop(host);
                self.scroll_x = sx;
                self.scroll_y = sy;
                for c in report.console {
                    self.push_console(c);
                }
                self.dialogs.extend(report.dialogs);
                if let Ok(parsed_url) = Url::parse(&self.url) {
                    for sc in &set_cookies {
                        cookies.parse_set_cookie(&parsed_url, sc);
                    }
                }
                self.title = doc.title();
            }
        }

        self.payload = TabPayload::Warm(Box::new(WarmPayload {
            doc,
            external_sheets,
        }));
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;

        if push_history {
            self.history.truncate(self.history_index + 1);
            let hid = self.next_history_id;
            self.next_history_id += 1;
            self.history.push(HistoryEntry {
                id: hid,
                url,
                title: self.title.clone(),
            });
            if self.history.len() > MAX_HISTORY_ENTRIES {
                self.history.remove(0);
            }
            self.history_index = self.history.len().saturating_sub(1);
        }
    }

    pub fn push_response_body(&mut self, request_id: String, body: StoredResponseBody) {
        self.response_bodies
            .get_or_insert_with(|| Box::new(ResponseBodyCache::default()))
            .insert(request_id, body);
    }

    pub fn get_response_body(&self, request_id: &str) -> Option<&StoredResponseBody> {
        self.response_bodies.as_ref()?.get(request_id)
    }

    pub fn push_history_entry(&mut self, url: String) {
        self.history.truncate(self.history_index + 1);
        let hid = self.next_history_id;
        self.next_history_id += 1;
        self.history.push(HistoryEntry {
            id: hid,
            url,
            title: self.title.clone(),
        });
        if self.history.len() > MAX_HISTORY_ENTRIES {
            self.history.remove(0);
        }
        self.history_index = self.history.len().saturating_sub(1);
    }

    pub fn external_sheets_cloned(&self) -> Vec<Arc<Stylesheet>> {
        match &self.payload {
            TabPayload::Hot(h) => h.external_sheets.clone(),
            TabPayload::Warm(w) => w.external_sheets.clone(),
            TabPayload::Frozen { external_sheets, .. } => external_sheets.clone(),
        }
    }

    pub fn replace_loaded_doc(&mut self, doc: Document, external_sheets: Vec<Arc<Stylesheet>>) {
        self.title = doc.title();
        self.payload = TabPayload::Warm(Box::new(WarmPayload {
            doc,
            external_sheets,
        }));
    }

    pub fn push_console(&mut self, entry: ConsoleEntry) {
        if self.console_log.len() >= MAX_CONSOLE_ENTRIES {
            self.console_log.pop_front();
        }
        self.console_log.push_back(entry);
    }

    pub fn push_network(&mut self, entry: NetworkEntry) {
        if self.network_log.len() >= MAX_NETWORK_ENTRIES {
            self.network_log.pop_front();
        }
        self.network_log.push_back(entry);
    }

    /// Demotes a Hot tab to Warm tier by evicting StyleTree, LayoutTree, and AXTree.
    pub fn demote_to_warm(&mut self) -> bool {
        let prev = std::mem::replace(
            &mut self.payload,
            TabPayload::Frozen {
                compressed_dom: Box::new([]),
                raw_dom_bytes: 0,
                node_count: 0,
                external_sheets: Vec::new(),
            },
        );
        match prev {
            TabPayload::Hot(h) => {
                let HotPayload {
                    mut doc,
                    external_sheets,
                    ..
                } = *h;
                doc.shrink_to_fit();
                self.payload = TabPayload::Warm(Box::new(WarmPayload {
                    doc,
                    external_sheets,
                }));
                self.last_response_body = None;
                self.response_bodies = None;
                true
            }
            other => {
                self.payload = other;
                false
            }
        }
    }

    /// Freezes a Hot or Warm tab into a single LZ4-compressed byte slice (~2–12 KB).
    pub fn freeze(&mut self) -> bool {
        if matches!(self.payload, TabPayload::Frozen { .. }) {
            return false;
        }
        let prev = std::mem::replace(
            &mut self.payload,
            TabPayload::Frozen {
                compressed_dom: Box::new([]),
                raw_dom_bytes: 0,
                node_count: 0,
                external_sheets: Vec::new(),
            },
        );
        let (doc, external_sheets) = match prev {
            TabPayload::Hot(h) => (h.doc, h.external_sheets),
            TabPayload::Warm(w) => (w.doc, w.external_sheets),
            TabPayload::Frozen { .. } => unreachable!(),
        };
        let raw_dom_bytes = doc.memory_bytes();
        let node_count = doc.node_count();
        let compressed = doc.to_frozen_bytes().into_boxed_slice();
        self.last_response_body = None;
        self.response_bodies = None;
        self.live_js = None;
        self.payload = TabPayload::Frozen {
            compressed_dom: compressed,
            raw_dom_bytes,
            node_count,
            external_sheets,
        };
        true
    }

    /// Transparently thaws a Frozen tab back to Warm in < 1 ms.
    pub fn thaw_to_warm(&mut self) -> Result<()> {
        if !matches!(self.payload, TabPayload::Frozen { .. }) {
            return Ok(());
        }
        let prev = std::mem::replace(
            &mut self.payload,
            TabPayload::Frozen {
                compressed_dom: Box::new([]),
                raw_dom_bytes: 0,
                node_count: 0,
                external_sheets: Vec::new(),
            },
        );
        match prev {
            TabPayload::Frozen {
                compressed_dom,
                external_sheets,
                ..
            } => {
                let doc = Document::from_frozen_bytes(&compressed_dom)?;
                self.payload = TabPayload::Warm(Box::new(WarmPayload {
                    doc,
                    external_sheets,
                }));
                Ok(())
            }
            other => {
                self.payload = other;
                Ok(())
            }
        }
    }

    /// Ensures the tab is in Hot tier (DOM + StyleTree + LayoutTree + AXTree materialized).
    pub fn ensure_hot(&mut self, default_profile: &BrowserProfile) -> Result<()> {
        if matches!(self.payload, TabPayload::Hot(_)) {
            return Ok(());
        }
        self.thaw_to_warm()?;
        let viewport = self
            .profile_override
            .as_ref()
            .unwrap_or(default_profile)
            .viewport;

        let prev = std::mem::replace(
            &mut self.payload,
            TabPayload::Frozen {
                compressed_dom: Box::new([]),
                raw_dom_bytes: 0,
                node_count: 0,
                external_sheets: Vec::new(),
            },
        );
        match prev {
            TabPayload::Warm(w) => {
                let WarmPayload {
                    doc,
                    external_sheets,
                } = *w;
                let styles = StyleEngine::compute(&doc, &external_sheets, viewport);
                let layout = LayoutTree::compute(&doc, &styles, viewport);
                let ax = AXTree::build(&doc, &styles, &layout, &self.url);
                self.payload = TabPayload::Hot(Box::new(HotPayload {
                    doc,
                    styles,
                    layout,
                    ax,
                    external_sheets,
                }));
                Ok(())
            }
            other => {
                self.payload = other;
                Ok(())
            }
        }
    }

    pub fn doc_mut(&mut self) -> Result<&mut Document> {
        self.thaw_to_warm()?;
        // Invalidate stale layout/ax if currently Hot by demoting to Warm
        self.demote_to_warm();
        match &mut self.payload {
            TabPayload::Warm(w) => Ok(&mut w.doc),
            _ => unreachable!(),
        }
    }

    pub fn doc_ref(&mut self) -> Result<&Document> {
        self.thaw_to_warm()?;
        match &self.payload {
            TabPayload::Hot(h) => Ok(&h.doc),
            TabPayload::Warm(w) => Ok(&w.doc),
            TabPayload::Frozen { .. } => unreachable!(),
        }
    }

    pub fn snapshot(
        &mut self,
        mode: SnapshotMode,
        max_chars: usize,
        profile: &BrowserProfile,
    ) -> Result<AgentSnapshot> {
        self.ensure_hot(profile)?;
        let TabPayload::Hot(h) = &self.payload else {
            unreachable!()
        };
        if mode == SnapshotMode::Markdown {
            let ext = extract_page(&h.doc, &h.ax, &self.url);
            // UTF-8 safe char truncation (prevents panics on Persian/Unicode text)
            let text = if ext.markdown.chars().count() > max_chars {
                ext.markdown.chars().take(max_chars).collect()
            } else {
                ext.markdown
            };
            return Ok(AgentSnapshot {
                url: self.url.clone(),
                title: self.title.clone(),
                mode,
                text,
                interactive_count: h.ax.refs.len(),
                refs: h.ax.refs.clone(),
            });
        }
        Ok(h.ax.render_snapshot(&self.url, &self.title, mode, max_chars))
    }

    pub fn extract(&mut self, profile: &BrowserProfile) -> Result<PageExtract> {
        self.ensure_hot(profile)?;
        let TabPayload::Hot(h) = &self.payload else {
            unreachable!()
        };
        Ok(extract_page(&h.doc, &h.ax, &self.url))
    }

    pub fn screenshot_png(&mut self, profile: &BrowserProfile) -> Result<Vec<u8>> {
        self.screenshot_png_opts(profile, false)
    }

    pub fn screenshot_png_opts(
        &mut self,
        profile: &BrowserProfile,
        full_page: bool,
    ) -> Result<Vec<u8>> {
        self.ensure_hot(profile)?;
        let scroll_y = self.scroll_y;
        let TabPayload::Hot(h) = &self.payload else {
            unreachable!()
        };
        Ok(render_png_with_options(
            &h.doc,
            &h.styles,
            &h.layout,
            &h.ax.node_to_ref,
            scroll_y,
            full_page,
        ))
    }

    pub fn render_pdf(&mut self) -> Result<Vec<u8>> {
        let title = self.title.clone();
        let url = self.url.clone();
        let doc = self.doc_ref()?;
        Ok(render_pdf(doc, &title, &url))
    }

    pub fn screenshot_svg(&mut self, profile: &BrowserProfile) -> Result<String> {
        self.ensure_hot(profile)?;
        let TabPayload::Hot(h) = &self.payload else {
            unreachable!()
        };
        Ok(render_svg(&h.doc, &h.styles, &h.layout, &h.ax.node_to_ref))
    }

    pub fn eval_js(
        &mut self,
        expression: &str,
        default_profile: &BrowserProfile,
        cookies: &CookieJar,
    ) -> Result<EvalResult> {
        self.eval_js_with_opts(expression, default_profile, cookies, JsOptions::default(), None)
    }

    pub fn eval_js_with_opts(
        &mut self,
        expression: &str,
        default_profile: &BrowserProfile,
        cookies: &CookieJar,
        options: JsOptions,
        net_handler: Option<Arc<dyn JsNetHandler>>,
    ) -> Result<EvalResult> {
        let profile = self
            .profile_override
            .clone()
            .unwrap_or_else(|| default_profile.clone());
        let cookies_hdr = Url::parse(&self.url)
            .map(|u| cookies.cookie_header_for(&u, false))
            .unwrap_or_default();
        let init_scripts: Vec<String> = self.init_scripts.iter().map(|(_, s)| s.clone()).collect();
        let history_urls: Vec<String> = self.history.iter().map(|h| h.url.clone()).collect();
        let history_index = self.history_index;
        let scroll_x = self.scroll_x;
        let scroll_y = self.scroll_y;

        self.thaw_to_warm()?;
        self.demote_to_warm();
        let TabPayload::Warm(w) = &mut self.payload else {
            unreachable!()
        };
        let doc = &mut w.doc;
        let external_sheets = w.external_sheets.clone();

        let mut url_copy = self.url.clone();
        let (res, new_cookies, new_title, sx, sy) = {
            let mut host = JsHostState {
                doc,
                url: &mut url_copy,
                profile: &profile,
                local_storage: &mut self.local_storage,
                session_storage: &mut self.session_storage,
                cookies_header: cookies_hdr,
                set_cookies: Vec::new(),
                console: Vec::new(),
                navigated_to: None,
                dialogs: Vec::new(),
                external_sheets,
                net_handler,
                options,
                scroll_x,
                scroll_y,
                history_urls,
                history_index,
            };
            let res = JsRuntime::evaluate_with_init(&mut host, &init_scripts, expression);
            let new_cookies = host.set_cookies;
            let new_title = host.doc.title();
            (res, new_cookies, new_title, host.scroll_x, host.scroll_y)
        };

        self.url = url_copy;
        self.title = new_title;
        self.scroll_x = sx;
        self.scroll_y = sy;
        if let Ok(u) = Url::parse(&self.url) {
            for sc in &new_cookies {
                cookies.parse_set_cookie(&u, sc);
            }
        }
        for c in &res.console {
            self.push_console(c.clone());
        }
        self.dialogs.extend(res.dialogs.clone());
        Ok(res)
    }

    pub fn perform_action(
        &mut self,
        action: AgentAction,
        default_profile: &BrowserProfile,
        cookies: &CookieJar,
    ) -> Result<ActionResult> {
        let profile = self
            .profile_override
            .clone()
            .unwrap_or_else(|| default_profile.clone());

        match action {
            AgentAction::Scroll { x, y } => {
                self.scroll_x = x.max(0.0);
                self.scroll_y = y.max(0.0);
                Ok(ActionResult {
                    ok: true,
                    detail: format!("scrolled to ({}, {})", self.scroll_x, self.scroll_y),
                    navigate_to: None,
                    pending_submit: None,
                })
            }
            AgentAction::Press { key } => {
                self.ensure_hot(&profile)?;
                let focused = match &self.payload {
                    TabPayload::Hot(h) => h.doc.focused_node,
                    _ => None,
                };
                if key.eq_ignore_ascii_case("Enter") {
                    if let Some(nid) = focused {
                        if let Some(sub) = self.build_form_submission(nid) {
                            let url = sub.url.clone();
                            let method = sub.method.clone();
                            return Ok(ActionResult {
                                ok: true,
                                detail: format!("submitted form ({method}) via Enter -> {url}"),
                                navigate_to: Some(url),
                                pending_submit: Some(sub),
                            });
                        }
                    }
                }
                Ok(ActionResult {
                    ok: true,
                    detail: format!("dispatched key `{key}`"),
                    navigate_to: None,
                    pending_submit: None,
                })
            }
            AgentAction::Focus { target } => {
                let nid = self.resolve_target(&target, &profile)?;
                self.doc_mut()?.focus(nid);
                Ok(ActionResult {
                    ok: true,
                    detail: format!("focused node {}", nid.0),
                    navigate_to: None,
                    pending_submit: None,
                })
            }
            AgentAction::Type {
                target,
                text,
                clear,
            } => {
                let nid = self.resolve_target(&target, &profile)?;
                {
                    let doc = self.doc_ref()?;
                    if doc.is_disabled(nid) || doc.is_inert(nid) {
                        return Ok(ActionResult {
                            ok: false,
                            detail: format!("cannot type into disabled/inert target {target}"),
                            navigate_to: None,
                            pending_submit: None,
                        });
                    }
                }
                let doc = self.doc_mut()?;
                doc.focus(nid);
                let next_val = if clear {
                    text.clone()
                } else {
                    format!("{}{text}", doc.form_value(nid))
                };
                doc.set_form_value(nid, next_val);
                Ok(ActionResult {
                    ok: true,
                    detail: format!("typed into {target}"),
                    navigate_to: None,
                    pending_submit: None,
                })
            }
            AgentAction::Select { target, value } => {
                let nid = self.resolve_target(&target, &profile)?;
                {
                    let doc = self.doc_ref()?;
                    if doc.is_disabled(nid) || doc.is_inert(nid) {
                        return Ok(ActionResult {
                            ok: false,
                            detail: format!("cannot select disabled/inert target {target}"),
                            navigate_to: None,
                            pending_submit: None,
                        });
                    }
                }
                let doc = self.doc_mut()?;
                doc.focus(nid);
                doc.set_form_value(nid, value.clone());
                Ok(ActionResult {
                    ok: true,
                    detail: format!("selected `{value}` on {target}"),
                    navigate_to: None,
                    pending_submit: None,
                })
            }
            AgentAction::Click { target, x, y } => {
                self.ensure_hot(&profile)?;
                let mut nid = if let Some(t) = target {
                    self.resolve_target(&t, &profile)?
                } else if let (Some(px), Some(py)) = (x, y) {
                    let TabPayload::Hot(h) = &self.payload else {
                        unreachable!()
                    };
                    h.layout
                        .hit_test(px, py)
                        .ok_or_else(|| NeroError::RefNotFound(format!("no element at ({px}, {py})")))?
                } else {
                    return Err(NeroError::RefNotFound("click requires target or (x, y)".into()));
                };

                // Redirect `<label>` clicks to its associated form control (`for="id"` or nested control)
                {
                    let doc = self.doc_ref()?;
                    if doc.node(nid).tag == sym::LABEL && !doc.is_inert(nid) {
                        let associated = doc
                            .get_attr(nid, sym::FOR)
                            .and_then(|for_id| doc.get_element_by_id(for_id))
                            .or_else(|| {
                                doc.descendants(nid).find(|&d| {
                                    let dn = doc.node(d);
                                    dn.kind == NodeKind::Element
                                        && matches!(dn.tag, sym::INPUT | sym::SELECT | sym::TEXTAREA)
                                })
                            });
                        if let Some(ctrl) = associated {
                            nid = ctrl;
                        }
                    }
                }

                let (tag, href, onclick, is_checkbox, is_radio, is_submit, blocked) = {
                    let doc = self.doc_ref()?;
                    let n = doc.node(nid);
                    let blocked = doc.is_disabled(nid) || doc.is_inert(nid);
                    let href = doc.get_attr(nid, sym::HREF).map(|s| s.to_string()).or_else(|| {
                        doc.ancestors(nid)
                            .find(|&a| doc.node(a).tag == sym::A && doc.has_attr(a, sym::HREF))
                            .and_then(|a| doc.get_attr(a, sym::HREF).map(|s| s.to_string()))
                    });
                    let onclick = doc.get_attr_str(nid, "onclick").map(|s| s.to_string());
                    let ty = doc.get_attr(nid, sym::TYPE).unwrap_or("");
                    let is_cb = n.tag == sym::INPUT && ty.eq_ignore_ascii_case("checkbox");
                    let is_rad = n.tag == sym::INPUT && ty.eq_ignore_ascii_case("radio");
                    let is_sub = (n.tag == sym::BUTTON && !ty.eq_ignore_ascii_case("button"))
                        || (n.tag == sym::INPUT && ty.eq_ignore_ascii_case("submit"));
                    (n.tag, href, onclick, is_cb, is_rad, is_sub, blocked)
                };

                if blocked {
                    return Ok(ActionResult {
                        ok: false,
                        detail: format!("cannot click disabled/inert <{}> (node {})", tag.as_str(), nid.0),
                        navigate_to: None,
                        pending_submit: None,
                    });
                }

                {
                    let doc = self.doc_mut()?;
                    doc.focus(nid);
                    if is_checkbox {
                        let c = doc.is_checked(nid);
                        doc.set_checked(nid, !c);
                    } else if is_radio {
                        doc.select_radio(nid);
                    }
                }

                let mut js_nav: Option<String> = None;
                if let Some(js) = onclick {
                    if let Ok(eval_res) = self.eval_js(&js, &profile, cookies) {
                        if let Some(next) = eval_res.navigated_to {
                            js_nav = Some(next);
                        }
                    }
                }

                if let Some(h) = href {
                    if let Some(js_code) = h.strip_prefix("javascript:") {
                        let decoded = decode_percent_only(js_code);
                        if let Ok(eval_res) = self.eval_js(&decoded, &profile, cookies) {
                            if let Some(next) = eval_res.navigated_to {
                                js_nav = Some(next);
                            }
                        }
                    } else if !h.starts_with('#') {
                        let resolved = Url::parse(&self.url)
                            .ok()
                            .and_then(|b| b.join(&h).ok())
                            .map(|u| u.to_string())
                            .unwrap_or(h);
                        return Ok(ActionResult {
                            ok: true,
                            detail: format!("clicked link <{}> -> {resolved}", tag.as_str()),
                            navigate_to: Some(resolved),
                            pending_submit: None,
                        });
                    }
                }

                if is_submit {
                    if let Some(sub) = self.build_form_submission(nid) {
                        let url = sub.url.clone();
                        let method = sub.method.clone();
                        return Ok(ActionResult {
                            ok: true,
                            detail: format!("clicked submit ({method}) -> {url}"),
                            navigate_to: Some(url),
                            pending_submit: Some(sub),
                        });
                    }
                }

                if let Some(next) = js_nav {
                    let resolved = Url::parse(&self.url)
                        .ok()
                        .and_then(|b| b.join(&next).ok())
                        .map(|u| u.to_string())
                        .unwrap_or(next);
                    return Ok(ActionResult {
                        ok: true,
                        detail: format!("clicked <{}> navigated via JS -> {resolved}", tag.as_str()),
                        navigate_to: Some(resolved),
                        pending_submit: None,
                    });
                }

                Ok(ActionResult {
                    ok: true,
                    detail: format!("clicked <{}> (node {})", tag.as_str(), nid.0),
                    navigate_to: None,
                    pending_submit: None,
                })
            }
        }
    }

    pub fn resolve_target_pub(&mut self, target: &str, profile: &BrowserProfile) -> Result<NodeId> {
        self.resolve_target(target, profile)
    }

    pub fn build_form_submission_pub(&mut self, trigger: NodeId) -> Option<FormSubmission> {
        self.build_form_submission(trigger)
    }

    fn resolve_target(&mut self, target: &str, profile: &BrowserProfile) -> Result<NodeId> {
        self.ensure_hot(profile)?;
        let TabPayload::Hot(h) = &self.payload else {
            unreachable!()
        };
        if target.starts_with('@') || target.starts_with('e') && target[1..].chars().all(|c| c.is_ascii_digit()) {
            if let Some(nid) = h.ax.resolve_ref(target) {
                return Ok(nid);
            }
        }
        if let Ok(Some(nid)) = query_selector(&h.doc, h.doc.root(), target) {
            return Ok(nid);
        }
        Err(NeroError::RefNotFound(target.to_string()))
    }

    fn build_form_submission(&mut self, trigger: NodeId) -> Option<FormSubmission> {
        let base = Url::parse(&self.url).ok()?;
        let doc = self.doc_ref().ok()?;
        let form = doc
            .ancestors(trigger)
            .find(|&a| doc.node(a).tag == sym::FORM)?;
        let action = doc.get_attr(form, sym::ACTION).unwrap_or("");
        let method = doc
            .get_attr(form, sym::METHOD)
            .unwrap_or("GET")
            .trim()
            .to_ascii_uppercase();
        let mut target_url = if action.is_empty() {
            base
        } else {
            base.join(action).ok()?
        };

        let mut pairs = Vec::new();
        for d in doc.descendants(form) {
            let n = doc.node(d);
            if n.kind != NodeKind::Element || doc.is_disabled(d) {
                continue;
            }
            let Some(name) = doc.get_attr(d, sym::NAME) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            match n.tag {
                sym::INPUT => {
                    let ty = doc.get_attr(d, sym::TYPE).unwrap_or("text").to_ascii_lowercase();
                    match ty.as_str() {
                        "checkbox" | "radio" => {
                            if !doc.is_checked(d) {
                                continue;
                            }
                            let val = doc
                                .get_attr(d, sym::VALUE)
                                .filter(|v| !v.is_empty())
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "on".into());
                            pairs.push((name.to_string(), val));
                        }
                        "button" | "reset" | "file" => continue,
                        "submit" | "image" => {
                            if d == trigger {
                                pairs.push((name.to_string(), doc.form_value(d)));
                            }
                        }
                        _ => {
                            pairs.push((name.to_string(), doc.form_value(d)));
                        }
                    }
                }
                sym::TEXTAREA | sym::SELECT => {
                    pairs.push((name.to_string(), doc.form_value(d)));
                }
                sym::BUTTON if d == trigger => {
                    let val = doc
                        .get_attr(d, sym::VALUE)
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| doc.inner_text(d));
                    pairs.push((name.to_string(), val));
                }
                _ => {}
            }
        }

        if method == "POST" {
            let enctype = doc
                .get_attr_str(form, "enctype")
                .unwrap_or("application/x-www-form-urlencoded")
                .to_ascii_lowercase();
            if enctype.contains("multipart/form-data") {
                let boundary = format!("----NeroForm{}", uuid::Uuid::new_v4().simple());
                let (ct, body) = encode_multipart_form(&pairs, &boundary);
                Some(FormSubmission {
                    url: target_url.to_string(),
                    method: "POST".into(),
                    content_type: Some(ct),
                    body: Some(body),
                })
            } else {
                let mut dummy = Url::parse("http://localhost/").unwrap();
                {
                    let mut qp = dummy.query_pairs_mut();
                    for (k, v) in pairs {
                        qp.append_pair(&k, &v);
                    }
                }
                let body = dummy.query().unwrap_or("").as_bytes().to_vec();
                Some(FormSubmission {
                    url: target_url.to_string(),
                    method: "POST".into(),
                    content_type: Some("application/x-www-form-urlencoded".into()),
                    body: Some(body),
                })
            }
        } else {
            if !pairs.is_empty() {
                let mut qp = target_url.query_pairs_mut();
                for (k, v) in pairs {
                    qp.append_pair(&k, &v);
                }
            }
            Some(FormSubmission {
                url: target_url.to_string(),
                method: "GET".into(),
                content_type: None,
                body: None,
            })
        }
    }
}

fn decode_percent_only(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn origin_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
        .filter(|o| !o.is_empty() && o != "null")
        .unwrap_or_default()
}

pub fn collect_inline_scripts(doc: &Document) -> Vec<ScriptEntry> {
    let mut classic = Vec::new();
    let mut modules = Vec::new();
    let mut idx = 0usize;
    for id in doc.descendants(doc.root()) {
        let n = doc.node(id);
        if n.kind != NodeKind::Element || n.tag != sym::SCRIPT || doc.has_attr(id, sym::SRC) {
            continue;
        }
        let ty = doc.get_attr(id, sym::TYPE);
        if !is_js_script_type(ty) {
            continue;
        }
        let src = doc.text_content(id);
        if src.trim().is_empty() || src.len() > 256 * 1024 {
            continue;
        }
        let is_mod = ty
            .map(|t| t.trim().eq_ignore_ascii_case("module"))
            .unwrap_or(false);
        if is_mod {
            modules.push(ScriptEntry::module(src, format!("inline-module#{idx}")));
        } else {
            classic.push(ScriptEntry::classic(src, format!("inline-script#{idx}")));
        }
        idx += 1;
    }
    classic.extend(modules);
    classic
}

pub fn is_js_script_type(ty: Option<&str>) -> bool {
    match ty {
        None | Some("") => true,
        Some(t) => {
            let low = t.trim().to_ascii_lowercase();
            low.contains("javascript") || low == "text/ecmascript" || low == "module"
        }
    }
}
