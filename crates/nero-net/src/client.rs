use crate::cookies::CookieJar;
use crate::inflate::{
    decompress_brotli, decompress_deflate, decompress_gzip, decompress_zlib, decompress_zstd,
};
use crate::proxy::ProxyConfig;
use crate::ssrf::{resolve_and_validate, SecurityPolicy};
use base64::Engine;
use bytes::Bytes;
use futures_util::future::BoxFuture;
use h2::client::SendRequest;
use http::{HeaderName, HeaderValue, Method, Request as HttpRequest, Uri};
use nero_core::{BrowserProfile, NeroError, Result};
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ResourceType {
    #[default]
    Document,
    Stylesheet,
    Script,
    Image,
    Media,
    Font,
    Xhr,
    Fetch,
    Other,
}

impl ResourceType {
    pub fn as_cdp_str(self) -> &'static str {
        match self {
            ResourceType::Document => "Document",
            ResourceType::Stylesheet => "Stylesheet",
            ResourceType::Script => "Script",
            ResourceType::Image => "Image",
            ResourceType::Media => "Media",
            ResourceType::Font => "Font",
            ResourceType::Xhr => "XHR",
            ResourceType::Fetch => "Fetch",
            ResourceType::Other => "Other",
        }
    }

    pub fn sec_fetch_dest(self) -> &'static str {
        match self {
            ResourceType::Document => "document",
            ResourceType::Stylesheet => "style",
            ResourceType::Script => "script",
            ResourceType::Image => "image",
            ResourceType::Media => "video",
            ResourceType::Font => "font",
            ResourceType::Xhr | ResourceType::Fetch => "empty",
            ResourceType::Other => "empty",
        }
    }

    pub fn accept_header(self) -> &'static str {
        match self {
            ResourceType::Document => {
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8"
            }
            ResourceType::Stylesheet => "text/css,*/*;q=0.1",
            ResourceType::Script => "*/*",
            ResourceType::Image => "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
            ResourceType::Media => "*/*",
            ResourceType::Font => "font/woff2,font/woff,*/*;q=0.1",
            ResourceType::Xhr | ResourceType::Fetch | ResourceType::Other => "*/*",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceRule {
    pub url_substring: String,
    pub action: RuleAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleAction {
    Block,
    Mock {
        status: u16,
        content_type: String,
        body: String,
    },
}

/// Advanced wildcard/glob pattern rule with optional resource-type scoping, header overrides,
/// and redirects (used by CDP `Network.setBlockedURLs` and custom routing rules).
#[derive(Debug, Clone)]
pub struct PatternRule {
    pub pattern: String,
    pub regex: Option<Regex>,
    pub resource_type: Option<ResourceType>,
    pub action: PatternAction,
}

#[derive(Debug, Clone)]
pub enum PatternAction {
    Block,
    Mock {
        status: u16,
        content_type: String,
        headers: Vec<(String, String)>,
        body: Bytes,
    },
    Redirect(String),
    AddHeaders(Vec<(String, String)>),
}

impl PatternRule {
    pub fn glob(pattern: impl Into<String>, resource_type: Option<ResourceType>, action: PatternAction) -> Self {
        let p = pattern.into();
        let regex = compile_glob(&p);
        Self {
            pattern: p,
            regex,
            resource_type,
            action,
        }
    }

    pub fn matches(&self, url: &str, rtype: ResourceType) -> bool {
        if let Some(rt) = self.resource_type {
            if rt != rtype {
                return false;
            }
        }
        if let Some(re) = &self.regex {
            re.is_match(url)
        } else {
            url.contains(&self.pattern)
        }
    }
}

/// Converts a CDP/Chrome URL glob (`*` matches any sequence, `?` matches single char) to regex.
pub fn compile_glob(pattern: &str) -> Option<Regex> {
    let mut re = String::with_capacity(pattern.len() * 2 + 4);
    for ch in pattern.chars() {
        match ch {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            other => {
                if "\\.+^$|()[]{}".contains(other) {
                    re.push('\\');
                }
                re.push(other);
            }
        }
    }
    Regex::new(&re).ok()
}

/// Decision returned by a CDP `Fetch.requestPaused` interceptor hook.
#[derive(Debug, Clone)]
pub enum InterceptDecision {
    Continue {
        url: Option<String>,
        method: Option<String>,
        headers: Option<Vec<(String, String)>>,
        post_data: Option<Vec<u8>>,
    },
    Fail {
        reason: String,
    },
    Fulfill {
        status: u16,
        headers: Vec<(String, String)>,
        body: Bytes,
    },
}

/// Async hook allowing CDP `Fetch` domain (or custom middleware) to inspect, modify, fulfill,
/// or abort outgoing requests in real time.
pub trait RequestInterceptor: Send + Sync {
    fn on_request<'a>(
        &'a self,
        req: &'a FetchRequest,
        resource_type: ResourceType,
    ) -> BoxFuture<'a, Option<InterceptDecision>>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkEntry {
    pub request_id: String,
    pub url: String,
    pub method: String,
    pub status: u16,
    pub mime_type: String,
    pub timing_ms: f64,
    pub encoded_bytes: usize,
    pub from_cache: bool,
    #[serde(default)]
    pub resource_type: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_ip: Option<String>,
    pub headers: HashMap<String, String>,
    pub response_headers: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub follow_redirects: bool,
    pub use_cache: bool,
    pub resource_type: ResourceType,
}

impl FetchRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(20),
            follow_redirects: true,
            use_cache: false,
            resource_type: ResourceType::Document,
        }
    }

    pub fn with_type(mut self, rtype: ResourceType) -> Self {
        self.resource_type = rtype;
        self
    }

    pub fn with_method(mut self, method: impl Into<String>) -> Self {
        self.method = method.into().to_ascii_uppercase();
        self
    }

    pub fn with_header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }

    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = Some(body);
        self
    }
}

#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub final_url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub content_type: String,
    pub body: Bytes,
    pub timing_ms: f64,
    pub from_cache: bool,
    pub protocol: String,
    pub remote_ip: Option<String>,
}

impl FetchResponse {
    pub fn text(&self) -> String {
        crate::charset::decode_response_text(&self.body, &self.content_type)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Freshness-aware HTTP cache entry supporting `Cache-Control`, `ETag`, and `Last-Modified`.
#[derive(Clone)]
struct CacheEntry {
    resp: Arc<FetchResponse>,
    etag: Option<String>,
    last_modified: Option<String>,
    expires_at: Option<Instant>,
    must_revalidate: bool,
}

impl CacheEntry {
    fn is_fresh(&self) -> bool {
        if self.must_revalidate {
            return false;
        }
        match self.expires_at {
            Some(exp) => Instant::now() < exp,
            None => true,
        }
    }
}

/// Strictly byte-bounded LRU shared resource cache across all tabs in the fleet.
pub struct SharedResourceCache {
    inner: Mutex<ResourceCacheInner>,
    max_entries: usize,
    max_total_bytes: usize,
}

#[derive(Default)]
struct ResourceCacheInner {
    map: HashMap<String, CacheEntry>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl Default for SharedResourceCache {
    fn default() -> Self {
        Self::new(2048)
    }
}

impl SharedResourceCache {
    pub fn new(max_entries: usize) -> Self {
        Self::with_limits(max_entries, 64 * 1024 * 1024)
    }

    pub fn with_limits(max_entries: usize, max_total_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(ResourceCacheInner::default()),
            max_entries: max_entries.max(16),
            max_total_bytes: max_total_bytes.max(1024 * 1024),
        }
    }

    pub fn get(&self, url: &str) -> Option<Arc<FetchResponse>> {
        let entry = self.inner.lock().map.get(url)?.clone();
        if entry.is_fresh() {
            Some(entry.resp)
        } else {
            None
        }
    }

    fn get_entry(&self, url: &str) -> Option<CacheEntry> {
        self.inner.lock().map.get(url).cloned()
    }

    pub fn put(&self, url: String, resp: FetchResponse) {
        let sz = resp.body.len();
        if sz > 2 * 1024 * 1024 || sz > self.max_total_bytes / 2 {
            return;
        }
        let cc = resp.header("cache-control").unwrap_or("").to_ascii_lowercase();
        if cc.contains("no-store") {
            return;
        }
        let must_revalidate = cc.contains("no-cache");
        let expires_at = parse_max_age(&cc).map(|secs| Instant::now() + Duration::from_secs(secs));
        let etag = resp.header("etag").map(|s| s.to_string());
        let last_modified = resp.header("last-modified").map(|s| s.to_string());

        let mut g = self.inner.lock();
        if let Some(prev) = g.map.remove(&url) {
            g.total_bytes = g.total_bytes.saturating_sub(prev.resp.body.len());
        }
        while (g.total_bytes + sz > self.max_total_bytes || g.map.len() >= self.max_entries)
            && !g.order.is_empty()
        {
            if let Some(oldest) = g.order.pop_front() {
                if let Some(evicted) = g.map.remove(&oldest) {
                    g.total_bytes = g.total_bytes.saturating_sub(evicted.resp.body.len());
                }
            }
        }
        g.total_bytes += sz;
        g.order.push_back(url.clone());
        g.map.insert(
            url,
            CacheEntry {
                resp: Arc::new(resp),
                etag,
                last_modified,
                expires_at,
                must_revalidate,
            },
        );
    }

    pub fn clear(&self) {
        let mut g = self.inner.lock();
        g.map.clear();
        g.order.clear();
        g.total_bytes = 0;
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn parse_max_age(cc_lower: &str) -> Option<u64> {
    for part in cc_lower.split(',') {
        let p = part.trim();
        if let Some(val) = p.strip_prefix("max-age=") {
            if let Ok(secs) = val.trim().trim_matches('"').parse::<u64>() {
                return Some(secs);
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PoolKey {
    is_tls: bool,
    host: String,
    port: u16,
}

enum PooledH1Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

struct IdleH1 {
    stream: PooledH1Stream,
    idle_since: Instant,
    remote_ip: Option<String>,
}

/// Async Chromium-134-compatible HTTP/2 + HTTP/1.1 Keep-Alive + TLS 1.3 (`tokio-rustls`) client.
///
/// Features:
/// - ALPN-negotiated HTTP/2 multiplexing (`h2`) with automatic HTTP/1.1 keep-alive fallback
/// - Pure-Rust `gzip`, `deflate`, `brotli` (`br`), and `zstd` decompression with 64 MB bomb caps
/// - SSRF / DNS-rebinding protection (`SecurityPolicy`) with pinned `SocketAddr` connections
/// - HTTP/HTTPS `CONNECT` and SOCKS5 proxy support (`ProxyConfig`)
/// - Wildcard/resource-type rules + async CDP `Fetch` interceptor hooks
type H2PoolEntry = (SendRequest<Bytes>, Option<String>);

pub struct HttpClient {
    tls_connector: TlsConnector,
    pub cache: Arc<SharedResourceCache>,
    pub rules: RwLock<Vec<ResourceRule>>,
    pub pattern_rules: RwLock<Vec<PatternRule>>,
    pub blocked_urls: RwLock<Vec<PatternRule>>,
    pub security_policy: RwLock<SecurityPolicy>,
    pub proxy: RwLock<Option<ProxyConfig>>,
    pub interceptor: RwLock<Option<Arc<dyn RequestInterceptor>>>,
    pub cache_disabled: AtomicBool,
    pub max_body_bytes: usize,
    h1_pool: Mutex<HashMap<PoolKey, Vec<IdleH1>>>,
    h2_pool: Mutex<HashMap<PoolKey, H2PoolEntry>>,
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpClient {
    pub fn new() -> Self {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring supports TLS 1.2/1.3")
            .with_root_certificates(root_store)
            .with_no_client_auth();
        cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let tls_connector = TlsConnector::from(Arc::new(cfg));
        Self {
            tls_connector,
            cache: Arc::new(SharedResourceCache::new(2048)),
            rules: RwLock::new(Vec::new()),
            pattern_rules: RwLock::new(Vec::new()),
            blocked_urls: RwLock::new(Vec::new()),
            security_policy: RwLock::new(SecurityPolicy::default()),
            proxy: RwLock::new(None),
            interceptor: RwLock::new(None),
            cache_disabled: AtomicBool::new(false),
            max_body_bytes: 16 * 1024 * 1024,
            h1_pool: Mutex::new(HashMap::new()),
            h2_pool: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_security_policy(&self, policy: SecurityPolicy) {
        *self.security_policy.write() = policy;
        self.clear_pools();
    }

    pub fn security_policy(&self) -> SecurityPolicy {
        self.security_policy.read().clone()
    }

    pub fn set_proxy(&self, proxy: Option<ProxyConfig>) {
        *self.proxy.write() = proxy;
        self.clear_pools();
    }

    pub fn set_interceptor(&self, interceptor: Option<Arc<dyn RequestInterceptor>>) {
        *self.interceptor.write() = interceptor;
    }

    pub fn set_blocked_urls(&self, patterns: Vec<String>) {
        let rules = patterns
            .into_iter()
            .map(|p| PatternRule::glob(p, None, PatternAction::Block))
            .collect();
        *self.blocked_urls.write() = rules;
    }

    pub fn set_cache_disabled(&self, disabled: bool) {
        self.cache_disabled.store(disabled, Ordering::Relaxed);
    }

    pub fn add_rule(&self, rule: ResourceRule) {
        self.rules.write().push(rule);
    }

    pub fn add_pattern_rule(&self, rule: PatternRule) {
        self.pattern_rules.write().push(rule);
    }

    pub fn clear_rules(&self) {
        self.rules.write().clear();
        self.pattern_rules.write().clear();
        self.blocked_urls.write().clear();
    }

    pub fn list_rules(&self) -> Vec<ResourceRule> {
        self.rules.read().clone()
    }

    pub fn clear_pools(&self) {
        self.h1_pool.lock().clear();
        self.h2_pool.lock().clear();
    }

    pub async fn fetch(
        &self,
        req: &FetchRequest,
        profile: &BrowserProfile,
        cookies: &CookieJar,
        extra_headers: &[(String, String)],
    ) -> Result<FetchResponse> {
        let started = Instant::now();
        let mut current_req = req.clone();
        let mut added_headers: Vec<(String, String)> = Vec::new();

        // 1. Check CDP Fetch async interceptor (if installed)
        let interceptor = self.interceptor.read().clone();
        if let Some(hook) = interceptor {
            if let Some(decision) = hook.on_request(&current_req, current_req.resource_type).await {
                match decision {
                    InterceptDecision::Fail { reason } => {
                        return Err(NeroError::Network(format!("request aborted: {reason}")));
                    }
                    InterceptDecision::Fulfill {
                        status,
                        headers,
                        body,
                    } => {
                        let ct = headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                            .map(|(_, v)| v.clone())
                            .unwrap_or_else(|| "application/octet-stream".into());
                        return Ok(FetchResponse {
                            final_url: current_req.url,
                            status,
                            headers,
                            content_type: ct,
                            body,
                            timing_ms: started.elapsed().as_secs_f64() * 1000.0,
                            from_cache: false,
                            protocol: "intercepted".into(),
                            remote_ip: None,
                        });
                    }
                    InterceptDecision::Continue {
                        url,
                        method,
                        headers,
                        post_data,
                    } => {
                        if let Some(u) = url {
                            current_req.url = u;
                        }
                        if let Some(m) = method {
                            current_req.method = m;
                        }
                        if let Some(h) = headers {
                            current_req.headers = h;
                        }
                        if let Some(b) = post_data {
                            current_req.body = Some(b);
                        }
                    }
                }
            }
        }

        // 2. Check legacy substring interception rules
        {
            let rules = self.rules.read();
            for rule in rules.iter() {
                if current_req.url.contains(&rule.url_substring) {
                    match &rule.action {
                        RuleAction::Block => {
                            return Err(NeroError::Network(format!(
                                "blocked by interception rule: {}",
                                rule.url_substring
                            )));
                        }
                        RuleAction::Mock {
                            status,
                            content_type,
                            body,
                        } => {
                            return Ok(FetchResponse {
                                final_url: current_req.url.clone(),
                                status: *status,
                                headers: vec![("content-type".into(), content_type.clone())],
                                content_type: content_type.clone(),
                                body: Bytes::from(body.clone()),
                                timing_ms: started.elapsed().as_secs_f64() * 1000.0,
                                from_cache: false,
                                protocol: "mock".into(),
                                remote_ip: None,
                            });
                        }
                    }
                }
            }
        }

        // 3. Check CDP Network.setBlockedURLs & advanced pattern rules
        {
            let blocked = self.blocked_urls.read();
            for rule in blocked.iter() {
                if rule.matches(&current_req.url, current_req.resource_type) {
                    return Err(NeroError::Network(format!(
                        "blocked by Network.setBlockedURLs: {}",
                        rule.pattern
                    )));
                }
            }
            let prules = self.pattern_rules.read();
            for rule in prules.iter() {
                if rule.matches(&current_req.url, current_req.resource_type) {
                    match &rule.action {
                        PatternAction::Block => {
                            return Err(NeroError::Network(format!(
                                "blocked by pattern rule: {}",
                                rule.pattern
                            )));
                        }
                        PatternAction::Mock {
                            status,
                            content_type,
                            headers,
                            body,
                        } => {
                            let mut h = headers.clone();
                            if !h.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
                                h.push(("content-type".into(), content_type.clone()));
                            }
                            return Ok(FetchResponse {
                                final_url: current_req.url.clone(),
                                status: *status,
                                headers: h,
                                content_type: content_type.clone(),
                                body: body.clone(),
                                timing_ms: started.elapsed().as_secs_f64() * 1000.0,
                                from_cache: false,
                                protocol: "mock".into(),
                                remote_ip: None,
                            });
                        }
                        PatternAction::Redirect(target) => {
                            current_req.url = target.clone();
                        }
                        PatternAction::AddHeaders(hdrs) => {
                            added_headers.extend(hdrs.iter().cloned());
                        }
                    }
                }
            }
        }

        // Built-in browser schemes (`about:`, `data:`)
        if current_req.url == "about:blank" || current_req.url.is_empty() {
            return Ok(FetchResponse {
                final_url: "about:blank".into(),
                status: 200,
                headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                content_type: "text/html; charset=utf-8".into(),
                body: Bytes::from_static(
                    b"<!DOCTYPE html><html><head><title></title></head><body></body></html>",
                ),
                timing_ms: 0.0,
                from_cache: false,
                protocol: "internal".into(),
                remote_ip: None,
            });
        }

        if current_req.url == "about:nero" {
            let html = format!(
                "<!DOCTYPE html><html><head><title>Nero Browser</title></head><body><h1>Nero Browser v0.3</h1><p>High-density Rust browser engine with live QuickJS-NG ES2023+ sessions, ES Modules, Flexbox/Grid/Table layout, HTTP/2 + ETag/304 caching, SSRF pinning, persistent profiles, and streaming CDP v1.3. Profile: {}</p></body></html>",
                profile.cdp_product_string()
            );
            return Ok(FetchResponse {
                final_url: "about:nero".into(),
                status: 200,
                headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                content_type: "text/html; charset=utf-8".into(),
                body: Bytes::from(html),
                timing_ms: 0.0,
                from_cache: false,
                protocol: "internal".into(),
                remote_ip: None,
            });
        }

        if let Some(data_rest) = current_req.url.strip_prefix("data:") {
            return parse_data_url(&current_req.url, data_rest);
        }

        let cache_on = current_req.use_cache && !self.cache_disabled.load(Ordering::Relaxed);
        let stale_entry = if cache_on && current_req.method.eq_ignore_ascii_case("GET") {
            if let Some(entry) = self.cache.get_entry(&current_req.url) {
                if entry.is_fresh() {
                    let mut r = (*entry.resp).clone();
                    r.from_cache = true;
                    r.timing_ms = started.elapsed().as_secs_f64() * 1000.0;
                    return Ok(r);
                }
                Some(entry)
            } else {
                None
            }
        } else {
            None
        };

        let policy = self.security_policy.read().clone();
        let max_hops = policy.max_redirects.max(1);
        let max_body = self.max_body_bytes.min(policy.max_body_bytes.max(1024));

        let mut current_url = Url::parse(&current_req.url)
            .map_err(|e| NeroError::InvalidUrl(format!("{}: {e}", current_req.url)))?;
        let mut method = current_req.method.clone();
        let mut body = current_req.body.clone();
        let mut req_headers = current_req.headers.clone();
        req_headers.extend(added_headers);
        if let Some(stale) = &stale_entry {
            if let Some(etag) = &stale.etag {
                if !req_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("if-none-match")) {
                    req_headers.push(("If-None-Match".into(), etag.clone()));
                }
            } else if let Some(lm) = &stale.last_modified {
                if !req_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("if-modified-since")) {
                    req_headers.push(("If-Modified-Since".into(), lm.clone()));
                }
            }
        }

        for _hop in 0..max_hops {
            let can_retry = method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD");
            let mut attempt = 0u8;
            let raw = loop {
                let res = tokio::time::timeout(
                    current_req.timeout,
                    self.send_single(
                        &current_url,
                        &method,
                        &req_headers,
                        extra_headers,
                        body.as_deref(),
                        profile,
                        cookies,
                        current_req.resource_type,
                        &policy,
                        max_body,
                        current_req.timeout,
                    ),
                )
                .await
                .map_err(|_| NeroError::Network(format!("request timed out: {current_url}")))??;
                if can_retry
                    && attempt < 2
                    && matches!(res.status, 429 | 502 | 503 | 504)
                {
                    let wait_ms = res
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
                        .and_then(|(_, v)| v.trim().parse::<u64>().ok())
                        .map(|secs| (secs * 1000).min(2000))
                        .unwrap_or_else(|| 120 * (attempt as u64 + 1));
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                    continue;
                }
                break res;
            };

            // Store Set-Cookie headers
            for (k, v) in &raw.headers {
                if k.eq_ignore_ascii_case("set-cookie") {
                    cookies.parse_set_cookie(&current_url, v);
                }
            }

            if current_req.follow_redirects && matches!(raw.status, 301..=303 | 307 | 308) {
                if let Some((_, loc)) = raw
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                {
                    if let Ok(next) = current_url.join(loc) {
                        // Validate redirect target scheme immediately (block file://, javascript:, etc.)
                        if !matches!(next.scheme(), "http" | "https") {
                            return Err(NeroError::Blocked(format!(
                                "disallowed redirect scheme: {}",
                                next.scheme()
                            )));
                        }
                        current_url = next;
                        if matches!(raw.status, 301..=303) {
                            method = "GET".into();
                            body = None;
                            req_headers.retain(|(k, _)| {
                                !k.eq_ignore_ascii_case("content-type")
                                    && !k.eq_ignore_ascii_case("content-length")
                            });
                        }
                        continue;
                    }
                }
            }

            // Handle HTTP 304 Not Modified revalidation against stale cache entry
            if raw.status == 304 {
                if let Some(stale) = stale_entry {
                    let mut resp = (*stale.resp).clone();
                    resp.from_cache = true;
                    resp.timing_ms = started.elapsed().as_secs_f64() * 1000.0;
                    for (k, v) in raw.headers {
                        if let Some(ex) = resp.headers.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(&k)) {
                            ex.1 = v;
                        } else {
                            resp.headers.push((k, v));
                        }
                    }
                    if cache_on {
                        self.cache.put(current_req.url.clone(), resp.clone());
                    }
                    return Ok(resp);
                }
            }

            let resp = FetchResponse {
                final_url: current_url.to_string(),
                status: raw.status,
                headers: raw.headers,
                content_type: raw.content_type,
                body: raw.body,
                timing_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
                protocol: raw.protocol,
                remote_ip: raw.remote_ip,
            };

            if cache_on && method.eq_ignore_ascii_case("GET") && resp.status == 200 {
                self.cache.put(current_req.url.clone(), resp.clone());
            }

            return Ok(resp);
        }

        Err(NeroError::Network(format!(
            "too many redirects (>{max_hops})"
        )))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_ordered_headers(
        url: &Url,
        req_headers: &[(String, String)],
        extra_headers: &[(String, String)],
        body: Option<&[u8]>,
        profile: &BrowserProfile,
        cookies: &CookieJar,
        rtype: ResourceType,
        include_h1_framing: bool,
    ) -> Vec<(String, String)> {
        let host = url.host_str().unwrap_or("");
        let host_header = match url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        };
        let mut ordered: Vec<(String, String)> = Vec::with_capacity(18);
        if include_h1_framing {
            ordered.push(("Host".into(), host_header));
            ordered.push(("Connection".into(), "keep-alive".into()));
        }
        ordered.extend([
            ("sec-ch-ua".into(), profile.sec_ch_ua.clone()),
            ("sec-ch-ua-mobile".into(), profile.sec_ch_ua_mobile.clone()),
            ("sec-ch-ua-platform".into(), profile.sec_ch_ua_platform.clone()),
        ]);
        if rtype == ResourceType::Document {
            ordered.push(("Upgrade-Insecure-Requests".into(), "1".into()));
        }
        let sec_fetch_site = compute_sec_fetch_site(url, req_headers, extra_headers);
        ordered.extend([
            ("User-Agent".into(), profile.user_agent.clone()),
            ("Accept".into(), rtype.accept_header().into()),
            ("Sec-Fetch-Site".into(), sec_fetch_site.into()),
            (
                "Sec-Fetch-Mode".into(),
                if rtype == ResourceType::Document {
                    "navigate".into()
                } else {
                    "cors".into()
                },
            ),
        ]);
        if rtype == ResourceType::Document {
            ordered.push(("Sec-Fetch-User".into(), "?1".into()));
        }
        ordered.extend([
            ("Sec-Fetch-Dest".into(), rtype.sec_fetch_dest().into()),
            ("Accept-Encoding".into(), "gzip, deflate, br, zstd".into()),
            ("Accept-Language".into(), profile.accept_language.clone()),
        ]);

        let cookie_hdr = cookies.cookie_header_for(url, true);
        if !cookie_hdr.is_empty() {
            ordered.push(("Cookie".into(), cookie_hdr));
        }

        for (k, v) in extra_headers.iter().chain(req_headers.iter()) {
            if let Some(existing) = ordered
                .iter_mut()
                .find(|(ek, _)| ek.eq_ignore_ascii_case(k))
            {
                existing.1 = v.clone();
            } else {
                ordered.push((k.clone(), v.clone()));
            }
        }
        if include_h1_framing {
            if let Some(b) = body {
                let cl_val = b.len().to_string();
                if let Some(existing) = ordered
                    .iter_mut()
                    .find(|(ek, _)| ek.eq_ignore_ascii_case("content-length"))
                {
                    existing.1 = cl_val;
                } else {
                    ordered.push(("Content-Length".into(), cl_val));
                }
            }
        }
        ordered
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_single(
        &self,
        url: &Url,
        method: &str,
        req_headers: &[(String, String)],
        extra_headers: &[(String, String)],
        body: Option<&[u8]>,
        profile: &BrowserProfile,
        cookies: &CookieJar,
        rtype: ResourceType,
        policy: &SecurityPolicy,
        max_body: usize,
        timeout: Duration,
    ) -> Result<RawHttpResponse> {
        let is_tls = match url.scheme() {
            "https" => true,
            "http" => false,
            other => {
                return Err(NeroError::InvalidUrl(format!(
                    "unsupported scheme: {other}"
                )));
            }
        };
        let host = url
            .host_str()
            .ok_or_else(|| NeroError::InvalidUrl("missing host".into()))?;
        let port = url
            .port_or_known_default()
            .unwrap_or(if is_tls { 443 } else { 80 });
        let key = PoolKey {
            is_tls,
            host: host.to_ascii_lowercase(),
            port,
        };

        // 1. Validate SSRF / security policy before touching any socket OR pool
        let proxy = self.proxy.read().clone();
        let pinned_addrs: Vec<SocketAddr> = if proxy.is_none() {
            resolve_and_validate(host, port, policy).await?
        } else {
            let bare = host.trim_matches(['[', ']']);
            if SecurityPolicy::host_matches_list(bare, &policy.blocked_hosts) {
                return Err(NeroError::Blocked(format!("host is blocked: {bare}")));
            }
            if policy.block_private_ips
                && !SecurityPolicy::host_matches_list(bare, &policy.allowed_hosts)
            {
                if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
                    if !crate::ssrf::is_public_ip(ip) {
                        return Err(NeroError::Blocked(format!(
                            "destination IP blocked under strict policy: {ip}"
                        )));
                    }
                }
            }
            Vec::new()
        };

        // 2. Fast path: reuse an active HTTP/2 multiplexed connection
        if is_tls {
            let cached_h2 = self.h2_pool.lock().get(&key).cloned();
            if let Some((send_req, remote_ip)) = cached_h2 {
                match self
                    .send_h2_request(
                        send_req,
                        url,
                        method,
                        req_headers,
                        extra_headers,
                        body,
                        profile,
                        cookies,
                        rtype,
                        max_body,
                        remote_ip,
                    )
                    .await
                {
                    Ok(resp) => return Ok(resp),
                    Err(_) => {
                        self.h2_pool.lock().remove(&key);
                    }
                }
            }
        }

        // 3. Fast path: reuse a warm HTTP/1.1 keep-alive connection (idempotent retries on stale EOF)
        if let Some(idle) = self.pop_idle_h1(&key) {
            let h1_headers = Self::build_ordered_headers(
                url,
                req_headers,
                extra_headers,
                body,
                profile,
                cookies,
                rtype,
                true,
            );
            let wire = build_h1_wire(method, url, &h1_headers, body);
            let mut stream = idle.stream;
            let res = match &mut stream {
                PooledH1Stream::Plain(s) => read_write_h1(s, &wire, method, max_body).await,
                PooledH1Stream::Tls(s) => read_write_h1(s.as_mut(), &wire, method, max_body).await,
            };
            if let Ok((raw, keep_alive)) = res {
                if keep_alive {
                    self.push_idle_h1(
                        key,
                        IdleH1 {
                            stream,
                            idle_since: Instant::now(),
                            remote_ip: idle.remote_ip.clone(),
                        },
                    );
                }
                return Ok(raw.with_meta("http/1.1", idle.remote_ip));
            }
            // Fall through to open a fresh socket if pooled connection was closed by server
        }

        // 4. Open a fresh pinned TCP (or proxied) connection
        let (tcp, remote_ip) = if let Some(p) = proxy {
            let s = p.connect_tunnel(host, port, timeout).await?;
            (s, None)
        } else {
            connect_pinned(&pinned_addrs).await?
        };
        let _ = tcp.set_nodelay(true);

        if is_tls {
            let server_name = ServerName::try_from(host.trim_matches(['[', ']']).to_string())
                .map_err(|e| NeroError::Network(format!("invalid TLS server name: {e}")))?;
            let tls_stream = self
                .tls_connector
                .connect(server_name, tcp)
                .await
                .map_err(|e| NeroError::Network(format!("tls handshake {host}: {e}")))?;
            let negotiated_h2 = tls_stream.get_ref().1.alpn_protocol() == Some(b"h2");
            if negotiated_h2 {
                let (h2_send, conn) = h2::client::handshake(tls_stream)
                    .await
                    .map_err(|e| NeroError::Network(format!("h2 handshake {host}: {e}")))?;
                let pool_ref = key.clone();
                tokio::spawn(async move {
                    if let Err(err) = conn.await {
                        let _ = (pool_ref, err);
                    }
                });
                self.h2_pool
                    .lock()
                    .insert(key.clone(), (h2_send.clone(), remote_ip.clone()));
                let res = self
                    .send_h2_request(
                        h2_send,
                        url,
                        method,
                        req_headers,
                        extra_headers,
                        body,
                        profile,
                        cookies,
                        rtype,
                        max_body,
                        remote_ip,
                    )
                    .await;
                if res.is_err() {
                    self.h2_pool.lock().remove(&key);
                }
                return res;
            }

            let h1_headers = Self::build_ordered_headers(
                url,
                req_headers,
                extra_headers,
                body,
                profile,
                cookies,
                rtype,
                true,
            );
            let wire = build_h1_wire(method, url, &h1_headers, body);
            let mut boxed = Box::new(tls_stream);
            let (raw, keep_alive) = read_write_h1(boxed.as_mut(), &wire, method, max_body).await?;
            if keep_alive {
                self.push_idle_h1(
                    key,
                    IdleH1 {
                        stream: PooledH1Stream::Tls(boxed),
                        idle_since: Instant::now(),
                        remote_ip: remote_ip.clone(),
                    },
                );
            }
            Ok(raw.with_meta("http/1.1", remote_ip))
        } else {
            let h1_headers = Self::build_ordered_headers(
                url,
                req_headers,
                extra_headers,
                body,
                profile,
                cookies,
                rtype,
                true,
            );
            let wire = build_h1_wire(method, url, &h1_headers, body);
            let mut tcp = tcp;
            let (raw, keep_alive) = read_write_h1(&mut tcp, &wire, method, max_body).await?;
            if keep_alive {
                self.push_idle_h1(
                    key,
                    IdleH1 {
                        stream: PooledH1Stream::Plain(tcp),
                        idle_since: Instant::now(),
                        remote_ip: remote_ip.clone(),
                    },
                );
            }
            Ok(raw.with_meta("http/1.1", remote_ip))
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_h2_request(
        &self,
        send_req: SendRequest<Bytes>,
        url: &Url,
        method: &str,
        req_headers: &[(String, String)],
        extra_headers: &[(String, String)],
        body: Option<&[u8]>,
        profile: &BrowserProfile,
        cookies: &CookieJar,
        rtype: ResourceType,
        max_body: usize,
        remote_ip: Option<String>,
    ) -> Result<RawHttpResponse> {
        let mut client = send_req
            .ready()
            .await
            .map_err(|e| NeroError::Network(format!("h2 not ready: {e}")))?;

        let uri: Uri = url
            .as_str()
            .parse()
            .map_err(|e| NeroError::InvalidUrl(format!("invalid h2 uri: {e}")))?;
        let http_method = Method::from_bytes(method.as_bytes())
            .map_err(|e| NeroError::InvalidUrl(format!("invalid method {method}: {e}")))?;
        let mut builder = HttpRequest::builder().method(http_method).uri(uri);

        let ordered = Self::build_ordered_headers(
            url,
            req_headers,
            extra_headers,
            body,
            profile,
            cookies,
            rtype,
            false,
        );
        for (k, v) in ordered {
            let kl = k.to_ascii_lowercase();
            if matches!(
                kl.as_str(),
                "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade" | "host"
            ) {
                continue;
            }
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(kl.as_bytes()),
                HeaderValue::from_str(&v),
            ) {
                builder = builder.header(hn, hv);
            }
        }
        let req = builder
            .body(())
            .map_err(|e| NeroError::Network(format!("h2 build req: {e}")))?;

        let end_of_stream = body.map(|b| b.is_empty()).unwrap_or(true);
        let (resp_fut, mut send_stream) = client
            .send_request(req, end_of_stream)
            .map_err(|e| NeroError::Network(format!("h2 send: {e}")))?;
        if let Some(b) = body {
            if !b.is_empty() {
                send_stream
                    .send_data(Bytes::copy_from_slice(b), true)
                    .map_err(|e| NeroError::Network(format!("h2 send body: {e}")))?;
            }
        }

        let resp = resp_fut
            .await
            .map_err(|e| NeroError::Network(format!("h2 response: {e}")))?;
        let status = resp.status().as_u16();
        let mut headers = Vec::with_capacity(resp.headers().len());
        let mut content_encoding = String::new();
        let mut content_type = "text/html; charset=utf-8".to_string();
        for (k, v) in resp.headers() {
            let key = k.as_str().to_ascii_lowercase();
            let val = String::from_utf8_lossy(v.as_bytes()).into_owned();
            if key == "content-encoding" {
                content_encoding = val.to_ascii_lowercase();
            } else if key == "content-type" {
                content_type = val.clone();
            }
            headers.push((key, val));
        }

        let mut body_stream = resp.into_body();
        let mut buf = Vec::new();
        if !matches!(status, 204 | 304) && !method.eq_ignore_ascii_case("HEAD") {
            while let Some(chunk) = body_stream.data().await {
                let data = chunk.map_err(|e| NeroError::Network(format!("h2 body read: {e}")))?;
                let len = data.len();
                if buf.len() + len > max_body {
                    return Err(NeroError::Network("response exceeded max body cap".into()));
                }
                buf.extend_from_slice(&data);
                let _ = body_stream.flow_control().release_capacity(len);
            }
        }

        let decoded = decode_content_encoding(&content_encoding, buf);
        Ok(RawHttpResponse {
            status,
            headers,
            content_type,
            body: Bytes::from(decoded),
            protocol: "h2".into(),
            remote_ip,
        })
    }

    fn pop_idle_h1(&self, key: &PoolKey) -> Option<IdleH1> {
        let mut pool = self.h1_pool.lock();
        let list = pool.get_mut(key)?;
        while let Some(entry) = list.pop() {
            if entry.idle_since.elapsed() < Duration::from_secs(30) {
                return Some(entry);
            }
        }
        None
    }

    fn push_idle_h1(&self, key: PoolKey, entry: IdleH1) {
        let mut pool = self.h1_pool.lock();
        let list = pool.entry(key).or_default();
        if list.len() < 8 {
            list.push(entry);
        }
    }
}

async fn connect_pinned(addrs: &[SocketAddr]) -> Result<(TcpStream, Option<String>)> {
    let mut last_err = None;
    for &sa in addrs {
        match TcpStream::connect(sa).await {
            Ok(s) => return Ok((s, Some(sa.ip().to_string()))),
            Err(e) => last_err = Some(e),
        }
    }
    Err(NeroError::Network(format!(
        "connect failed: {}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "no addresses".into())
    )))
}

fn build_h1_wire(
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Vec<u8> {
    let path_and_query = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let mut wire = String::with_capacity(512);
    wire.push_str(&format!("{method} {path_and_query} HTTP/1.1\r\n"));
    for (k, v) in headers {
        wire.push_str(&format!("{k}: {v}\r\n"));
    }
    wire.push_str("\r\n");
    let mut bytes = wire.into_bytes();
    if let Some(b) = body {
        bytes.extend_from_slice(b);
    }
    bytes
}

struct RawHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    content_type: String,
    body: Bytes,
    protocol: String,
    remote_ip: Option<String>,
}

impl RawHttpResponse {
    fn with_meta(mut self, protocol: &str, remote_ip: Option<String>) -> Self {
        self.protocol = protocol.into();
        self.remote_ip = remote_ip;
        self
    }
}

async fn read_write_h1<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    wire: &[u8],
    method: &str,
    max_body: usize,
) -> Result<(RawHttpResponse, bool)> {
    stream
        .write_all(wire)
        .await
        .map_err(|e| NeroError::Network(format!("http write: {e}")))?;
    stream
        .flush()
        .await
        .map_err(|e| NeroError::Network(format!("http flush: {e}")))?;

    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 8192];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 128 * 1024 {
            return Err(NeroError::Network("HTTP headers exceed 128KB cap".into()));
        }
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| NeroError::Network(format!("http header read: {e}")))?;
        if n == 0 {
            return Err(NeroError::Network(
                "connection closed before HTTP response headers".into(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let head_str = String::from_utf8_lossy(&buf[..head_end]);
    let mut lines = head_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| NeroError::Network("missing HTTP status line".into()))?;
    let status: u16 = status_line
        .split_ascii_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    let is_h10 = status_line.starts_with("HTTP/1.0");

    let mut headers = Vec::new();
    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    let mut content_encoding = String::new();
    let mut content_type = "text/html; charset=utf-8".to_string();
    let mut conn_close = is_h10;
    let mut conn_keep_alive = false;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            let val_low = val.to_ascii_lowercase();
            if key == "transfer-encoding" && val_low.contains("chunked") {
                is_chunked = true;
            } else if key == "content-length" {
                content_length = val.parse::<usize>().ok();
            } else if key == "content-encoding" {
                content_encoding = val_low;
            } else if key == "content-type" {
                content_type = val.clone();
            } else if key == "connection" {
                if val_low.contains("close") {
                    conn_close = true;
                } else if val_low.contains("keep-alive") {
                    conn_keep_alive = true;
                }
            }
            headers.push((key, val));
        }
    }

    let mut body_buf = buf.split_off(head_end + 4);
    let mut keep_alive = !conn_close && (!is_h10 || conn_keep_alive);

    if matches!(status, 204 | 304) || method.eq_ignore_ascii_case("HEAD") {
        body_buf.clear();
    } else if is_chunked {
        loop {
            if chunked_complete(&body_buf) {
                break;
            }
            if body_buf.len() > max_body.saturating_mul(2) {
                return Err(NeroError::Network("chunked response exceeded max cap".into()));
            }
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|e| NeroError::Network(format!("http chunk read: {e}")))?;
            if n == 0 {
                keep_alive = false;
                break;
            }
            body_buf.extend_from_slice(&tmp[..n]);
        }
        body_buf = decode_chunked(&body_buf);
    } else if let Some(cl) = content_length {
        if cl > max_body {
            return Err(NeroError::Network("response exceeded max body cap".into()));
        }
        while body_buf.len() < cl {
            let need = (cl - body_buf.len()).min(tmp.len());
            let n = stream
                .read(&mut tmp[..need])
                .await
                .map_err(|e| NeroError::Network(format!("http body read: {e}")))?;
            if n == 0 {
                keep_alive = false;
                break;
            }
            body_buf.extend_from_slice(&tmp[..n]);
        }
        body_buf.truncate(cl);
    } else {
        // No Content-Length / chunked: read until EOF (never pool socket afterwards)
        keep_alive = false;
        loop {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        return NeroError::Network("eof".into());
                    }
                    NeroError::Network(format!("http eof read: {e}"))
                });
            match n {
                Ok(0) => break,
                Ok(n) => {
                    if body_buf.len() + n > max_body {
                        return Err(NeroError::Network("response exceeded max body cap".into()));
                    }
                    body_buf.extend_from_slice(&tmp[..n]);
                }
                Err(NeroError::Network(m)) if m == "eof" => break,
                Err(e) => return Err(e),
            }
        }
    }

    let decoded = decode_content_encoding(&content_encoding, body_buf);
    Ok((
        RawHttpResponse {
            status,
            headers,
            content_type,
            body: Bytes::from(decoded),
            protocol: "http/1.1".into(),
            remote_ip: None,
        },
        keep_alive,
    ))
}

fn chunked_complete(mut data: &[u8]) -> bool {
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            return false;
        };
        let size_line = String::from_utf8_lossy(&data[..pos]);
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(hex_part, 16) else {
            return true;
        };
        data = &data[pos + 2..];
        if size == 0 {
            return data.starts_with(b"\r\n") || data.windows(4).any(|w| w == b"\r\n\r\n");
        }
        if data.len() < size + 2 {
            return false;
        }
        data = &data[size + 2..];
    }
}

fn decode_content_encoding(encoding: &str, body_bytes: Vec<u8>) -> Vec<u8> {
    if body_bytes.is_empty() {
        return body_bytes;
    }
    match encoding.trim() {
        "gzip" | "x-gzip" => decompress_gzip(&body_bytes).unwrap_or(body_bytes),
        "deflate" => decompress_zlib(&body_bytes)
            .or_else(|_| decompress_deflate(&body_bytes))
            .unwrap_or(body_bytes),
        "br" => decompress_brotli(&body_bytes).unwrap_or(body_bytes),
        "zstd" => decompress_zstd(&body_bytes).unwrap_or(body_bytes),
        _ => body_bytes,
    }
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&data[..pos]);
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(hex_part, 16) else {
            break;
        };
        data = &data[pos + 2..];
        if size == 0 || size > data.len() {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = if data.len() >= size + 2 {
            &data[size + 2..]
        } else {
            &[]
        };
    }
    out
}

fn parse_data_url(full: &str, rest: &str) -> Result<FetchResponse> {
    let Some((meta, payload)) = rest.split_once(',') else {
        return Err(NeroError::InvalidUrl("invalid data: URL".into()));
    };
    let is_b64 = meta.ends_with(";base64");
    let mime = meta.trim_end_matches(";base64").trim();
    let content_type = if mime.is_empty() {
        "text/html; charset=utf-8".to_string()
    } else {
        mime.to_string()
    };
    let bytes = if is_b64 {
        base64::engine::general_purpose::STANDARD
            .decode(payload.trim())
            .map_err(|e| NeroError::InvalidUrl(format!("invalid base64 data url: {e}")))?
    } else {
        percent_encoding::percent_decode_str(payload).collect()
    };
    Ok(FetchResponse {
        final_url: full.to_string(),
        status: 200,
        headers: vec![("content-type".into(), content_type.clone())],
        content_type,
        body: Bytes::from(bytes),
        timing_ms: 0.0,
        from_cache: false,
        protocol: "data".into(),
        remote_ip: None,
    })
}

fn compute_sec_fetch_site(
    target: &Url,
    req_headers: &[(String, String)],
    extra_headers: &[(String, String)],
) -> &'static str {
    let referer = req_headers
        .iter()
        .chain(extra_headers.iter())
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case("referer"))
        .map(|(_, v)| v.as_str());
    let Some(ref_url) = referer.and_then(|r| Url::parse(r).ok()) else {
        return "none";
    };
    if ref_url.origin() == target.origin() {
        return "same-origin";
    }
    let r_host = ref_url.host_str().unwrap_or("").to_ascii_lowercase();
    let t_host = target.host_str().unwrap_or("").to_ascii_lowercase();
    let site_of = |h: &str| -> String {
        let parts: Vec<&str> = h.split('.').collect();
        if parts.len() >= 2 {
            format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1])
        } else {
            h.to_string()
        }
    };
    if !r_host.is_empty() && site_of(&r_host) == site_of(&t_host) {
        "same-site"
    } else {
        "cross-site"
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn cache_respects_no_store_and_sec_fetch_site() {
        let cache = SharedResourceCache::new(32);
        let no_store = FetchResponse {
            final_url: "https://a.example/s".into(),
            status: 200,
            headers: vec![("cache-control".into(), "no-store".into())],
            content_type: "text/plain".into(),
            body: Bytes::from_static(b"secret"),
            timing_ms: 1.0,
            from_cache: false,
            protocol: "h2".into(),
            remote_ip: None,
        };
        cache.put("https://a.example/s".into(), no_store);
        assert!(cache.get("https://a.example/s").is_none());

        let t = Url::parse("https://app.example.com/api").unwrap();
        assert_eq!(compute_sec_fetch_site(&t, &[("Referer".into(), "https://app.example.com/page".into())], &[]), "same-origin");
        assert_eq!(compute_sec_fetch_site(&t, &[("Referer".into(), "https://www.example.com/page".into())], &[]), "same-site");
        assert_eq!(compute_sec_fetch_site(&t, &[("Referer".into(), "https://other.org/".into())], &[]), "cross-site");
        assert_eq!(compute_sec_fetch_site(&t, &[], &[]), "none");
    }

    #[tokio::test]
    async fn http_etag_304_revalidation_works() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            // Request 1: 200 with ETag + no-cache
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s1.read(&mut buf).await.unwrap();
            s1.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nETag: \"v1\"\r\nCache-Control: no-cache\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
            ).await.unwrap();
            // Request 2: must send If-None-Match: "v1" -> respond 304 Not Modified
            let (mut s2, _) = listener.accept().await.unwrap();
            let n = s2.read(&mut buf).await.unwrap();
            let req2 = String::from_utf8_lossy(&buf[..n]);
            assert!(req2.to_ascii_lowercase().contains("if-none-match: \"v1\""), "missing If-None-Match in:\n{req2}");
            s2.write_all(
                b"HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nCache-Control: max-age=60\r\nConnection: close\r\n\r\n",
            ).await.unwrap();
        });

        let client = HttpClient::new();
        let pol = SecurityPolicy {
            block_private_ips: false,
            ..Default::default()
        };
        client.set_security_policy(pol);
        let cookies = CookieJar::new();
        let profile = BrowserProfile::default();
        let mut req = FetchRequest::get(format!("http://{addr}/item"));
        req.use_cache = true;

        let r1 = client.fetch(&req, &profile, &cookies, &[]).await.unwrap();
        assert_eq!(r1.status, 200);
        assert!(!r1.from_cache);
        assert_eq!(r1.text(), "hello");

        let r2 = client.fetch(&req, &profile, &cookies, &[]).await.unwrap();
        assert_eq!(r2.status, 200);
        assert!(r2.from_cache);
        assert_eq!(r2.text(), "hello");

        srv.await.unwrap();
    }
}
