use crate::cookies::CookieJar;
use crate::inflate::{decompress_deflate, decompress_gzip, decompress_zlib};
use base64::Engine;
use bytes::Bytes;
use nero_core::{BrowserProfile, NeroError, Result};
use parking_lot::{Mutex, RwLock};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceRule {
    pub url_substring: String,
    pub action: RuleAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleAction {
    Block,
    Mock { status: u16, content_type: String, body: String },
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
        }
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
}

impl FetchResponse {
    pub fn text(&self) -> String {
        crate::charset::decode_response_text(&self.body, &self.content_type)
    }
}

/// Strictly byte-bounded LRU shared resource cache across all tabs in the fleet.
/// Prevents unbounded RAM growth even across thousands of heavy 1+ MB web pages.
pub struct SharedResourceCache {
    inner: Mutex<ResourceCacheInner>,
    max_entries: usize,
    max_total_bytes: usize,
}

#[derive(Default)]
struct ResourceCacheInner {
    map: HashMap<String, Arc<FetchResponse>>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl Default for SharedResourceCache {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl SharedResourceCache {
    pub fn new(max_entries: usize) -> Self {
        Self::with_limits(max_entries, 16 * 1024 * 1024)
    }

    pub fn with_limits(max_entries: usize, max_total_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(ResourceCacheInner::default()),
            max_entries: max_entries.max(16),
            max_total_bytes: max_total_bytes.max(1024 * 1024),
        }
    }

    pub fn get(&self, url: &str) -> Option<Arc<FetchResponse>> {
        self.inner.lock().map.get(url).cloned()
    }

    pub fn put(&self, url: String, resp: FetchResponse) {
        let sz = resp.body.len();
        if sz > 2 * 1024 * 1024 || sz > self.max_total_bytes / 2 {
            return;
        }
        let mut g = self.inner.lock();
        if let Some(prev) = g.map.remove(&url) {
            g.total_bytes = g.total_bytes.saturating_sub(prev.body.len());
        }
        while (g.total_bytes + sz > self.max_total_bytes || g.map.len() >= self.max_entries)
            && !g.order.is_empty()
        {
            if let Some(oldest) = g.order.pop_front() {
                if let Some(evicted) = g.map.remove(&oldest) {
                    g.total_bytes = g.total_bytes.saturating_sub(evicted.body.len());
                }
            }
        }
        g.total_bytes += sz;
        g.order.push_back(url.clone());
        g.map.insert(url, Arc::new(resp));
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

/// Async Chromium-134-compatible HTTP/1.1 + TLS 1.3 client with exact header ordering,
/// RFC 6265 cookies, gzip/deflate decoding, `data:`/`about:` schemes, and request interception.
pub struct HttpClient {
    tls_config: Arc<ClientConfig>,
    pub cache: Arc<SharedResourceCache>,
    pub rules: RwLock<Vec<ResourceRule>>,
    pub max_body_bytes: usize,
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
        let mut cfg = ClientConfig::builder()
            .with_root_certificates(root_store)
            .with_no_client_auth();
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Self {
            tls_config: Arc::new(cfg),
            cache: Arc::new(SharedResourceCache::new(2048)),
            rules: RwLock::new(Vec::new()),
            max_body_bytes: 16 * 1024 * 1024,
        }
    }

    pub fn add_rule(&self, rule: ResourceRule) {
        self.rules.write().push(rule);
    }

    pub fn clear_rules(&self) {
        self.rules.write().clear();
    }

    pub fn list_rules(&self) -> Vec<ResourceRule> {
        self.rules.read().clone()
    }

    pub async fn fetch(
        &self,
        req: &FetchRequest,
        profile: &BrowserProfile,
        cookies: &CookieJar,
        extra_headers: &[(String, String)],
    ) -> Result<FetchResponse> {
        let started = Instant::now();

        // Check interception rules first
        {
            let rules = self.rules.read();
            for rule in rules.iter() {
                if req.url.contains(&rule.url_substring) {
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
                                final_url: req.url.clone(),
                                status: *status,
                                headers: vec![("content-type".into(), content_type.clone())],
                                content_type: content_type.clone(),
                                body: Bytes::from(body.clone()),
                                timing_ms: started.elapsed().as_secs_f64() * 1000.0,
                                from_cache: false,
                            });
                        }
                    }
                }
            }
        }

        // Built-in browser schemes (`about:`, `data:`)
        if req.url == "about:blank" || req.url.is_empty() {
            return Ok(FetchResponse {
                final_url: "about:blank".into(),
                status: 200,
                headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                content_type: "text/html; charset=utf-8".into(),
                body: Bytes::from_static(b"<!DOCTYPE html><html><head><title></title></head><body></body></html>"),
                timing_ms: 0.0,
                from_cache: false,
            });
        }

        if req.url == "about:nero" {
            let html = format!(
                "<!DOCTYPE html><html><head><title>Nero Browser</title></head><body><h1>Nero Browser</h1><p>Hyper-dense Rust browser engine for AI agents &amp; bots. Profile: {}</p></body></html>",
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
            });
        }

        if let Some(data_rest) = req.url.strip_prefix("data:") {
            return parse_data_url(&req.url, data_rest);
        }

        if req.use_cache && req.method.eq_ignore_ascii_case("GET") {
            if let Some(cached) = self.cache.get(&req.url) {
                let mut r = (*cached).clone();
                r.from_cache = true;
                r.timing_ms = started.elapsed().as_secs_f64() * 1000.0;
                return Ok(r);
            }
        }

        let mut current_url = Url::parse(&req.url)
            .map_err(|e| NeroError::InvalidUrl(format!("{}: {e}", req.url)))?;
        let mut method = req.method.clone();
        let mut body = req.body.clone();
        let mut req_headers = req.headers.clone();

        for _hop in 0..10 {
            let raw = tokio::time::timeout(
                req.timeout,
                self.send_single(
                    &current_url,
                    &method,
                    &req_headers,
                    extra_headers,
                    body.as_deref(),
                    profile,
                    cookies,
                ),
            )
            .await
            .map_err(|_| NeroError::Network(format!("request timed out: {current_url}")))??;

            // Store Set-Cookie headers
            for (k, v) in &raw.headers {
                if k.eq_ignore_ascii_case("set-cookie") {
                    cookies.parse_set_cookie(&current_url, v);
                }
            }

            if req.follow_redirects && matches!(raw.status, 301..=303 | 307 | 308) {
                if let Some((_, loc)) = raw
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                {
                    if let Ok(next) = current_url.join(loc) {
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

            let resp = FetchResponse {
                final_url: current_url.to_string(),
                status: raw.status,
                headers: raw.headers,
                content_type: raw.content_type,
                body: raw.body,
                timing_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
            };

            if req.use_cache && method.eq_ignore_ascii_case("GET") && resp.status == 200 {
                self.cache.put(req.url.clone(), resp.clone());
            }

            return Ok(resp);
        }

        Err(NeroError::Network("too many redirects (>10)".into()))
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
    ) -> Result<RawHttpResponse> {
        let scheme = url.scheme();
        let is_tls = match scheme {
            "https" => true,
            "http" => false,
            other => return Err(NeroError::InvalidUrl(format!("unsupported scheme: {other}"))),
        };

        let host = url
            .host_str()
            .ok_or_else(|| NeroError::InvalidUrl("missing host".into()))?;
        let port = url.port_or_known_default().unwrap_or(if is_tls { 443 } else { 80 });

        let path_and_query = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        let host_header = match url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        };

        // Construct exact Chromium 134 HTTP/1.1 wire header order, deduplicating overrides
        let mut ordered_headers: Vec<(String, String)> = vec![
            ("Host".into(), host_header),
            ("Connection".into(), "close".into()),
            ("sec-ch-ua".into(), profile.sec_ch_ua.clone()),
            ("sec-ch-ua-mobile".into(), profile.sec_ch_ua_mobile.clone()),
            ("sec-ch-ua-platform".into(), profile.sec_ch_ua_platform.clone()),
            ("Upgrade-Insecure-Requests".into(), "1".into()),
            ("User-Agent".into(), profile.user_agent.clone()),
            (
                "Accept".into(),
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8".into(),
            ),
            ("Sec-Fetch-Site".into(), "none".into()),
            ("Sec-Fetch-Mode".into(), "navigate".into()),
            ("Sec-Fetch-User".into(), "?1".into()),
            ("Sec-Fetch-Dest".into(), "document".into()),
            ("Accept-Encoding".into(), "gzip, deflate".into()),
            ("Accept-Language".into(), profile.accept_language.clone()),
        ];

        let cookie_hdr = cookies.cookie_header_for(url, true);
        if !cookie_hdr.is_empty() {
            ordered_headers.push(("Cookie".into(), cookie_hdr));
        }

        for (k, v) in extra_headers.iter().chain(req_headers.iter()) {
            if let Some(existing) = ordered_headers
                .iter_mut()
                .find(|(ek, _)| ek.eq_ignore_ascii_case(k))
            {
                existing.1 = v.clone();
            } else {
                ordered_headers.push((k.clone(), v.clone()));
            }
        }
        if let Some(b) = body {
            let cl_val = b.len().to_string();
            if let Some(existing) = ordered_headers
                .iter_mut()
                .find(|(ek, _)| ek.eq_ignore_ascii_case("content-length"))
            {
                existing.1 = cl_val;
            } else {
                ordered_headers.push(("Content-Length".into(), cl_val));
            }
        }

        let mut wire = String::with_capacity(512);
        wire.push_str(&format!("{method} {path_and_query} HTTP/1.1\r\n"));
        for (k, v) in ordered_headers {
            wire.push_str(&format!("{k}: {v}\r\n"));
        }
        wire.push_str("\r\n");

        let mut req_bytes = wire.into_bytes();
        if let Some(b) = body {
            req_bytes.extend_from_slice(b);
        }

        let addr = format!("{host}:{port}");
        let raw_bytes = if is_tls {
            let tls_cfg = Arc::clone(&self.tls_config);
            let server_name = ServerName::try_from(host.to_string())
                .map_err(|e| NeroError::Network(format!("invalid TLS server name: {e}")))?;
            let max_bytes = self.max_body_bytes;
            // Run rustls TLS 1.3 handshake + transfer cleanly on blocking pool to avoid manual poll bugs
            tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                let tcp = std::net::TcpStream::connect(&addr)
                    .map_err(|e| NeroError::Network(format!("connect {addr}: {e}")))?;
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(15)));
                let _ = tcp.set_write_timeout(Some(Duration::from_secs(15)));
                let conn = ClientConnection::new(tls_cfg, server_name)
                    .map_err(|e| NeroError::Network(format!("tls init: {e}")))?;
                let mut stream = rustls::StreamOwned::new(conn, tcp);
                stream
                    .write_all(&req_bytes)
                    .map_err(|e| NeroError::Network(format!("tls write: {e}")))?;
                stream
                    .flush()
                    .map_err(|e| NeroError::Network(format!("tls flush: {e}")))?;
                let mut buf = Vec::with_capacity(8192);
                let mut tmp = [0u8; 8192];
                loop {
                    match stream.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => {
                            if buf.len() + n > max_bytes {
                                return Err(NeroError::Network("response exceeded max body cap".into()));
                            }
                            buf.extend_from_slice(&tmp[..n]);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                        Err(e) => return Err(NeroError::Network(format!("tls read: {e}"))),
                    }
                }
                Ok(buf)
            })
            .await
            .map_err(|e| NeroError::Network(format!("tls task join: {e}")))??
        } else {
            let mut tcp = TcpStream::connect(&addr)
                .await
                .map_err(|e| NeroError::Network(format!("connect {addr}: {e}")))?;
            tcp.write_all(&req_bytes)
                .await
                .map_err(|e| NeroError::Network(format!("http write: {e}")))?;
            let mut buf = Vec::with_capacity(8192);
            let mut tmp = [0u8; 8192];
            loop {
                let n = tcp
                    .read(&mut tmp)
                    .await
                    .map_err(|e| NeroError::Network(format!("http read: {e}")))?;
                if n == 0 {
                    break;
                }
                if buf.len() + n > self.max_body_bytes {
                    return Err(NeroError::Network("response exceeded max body cap".into()));
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            buf
        };

        parse_http_response(&raw_bytes)
    }
}

struct RawHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    content_type: String,
    body: Bytes,
}

fn parse_http_response(raw: &[u8]) -> Result<RawHttpResponse> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| NeroError::Network("malformed HTTP response: missing header terminator".into()))?;

    let head_str = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| NeroError::Network("missing HTTP status line".into()))?;
    let status: u16 = status_line
        .split_ascii_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);

    let mut headers = Vec::new();
    let mut is_chunked = false;
    let mut content_encoding = String::new();
    let mut content_type = "text/html; charset=utf-8".to_string();

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if key == "content-encoding" {
                content_encoding = val.to_ascii_lowercase();
            } else if key == "content-type" {
                content_type = val.clone();
            }
            headers.push((key, val));
        }
    }

    let raw_body = &raw[split + 4..];
    if status == 204 || status == 304 || raw_body.is_empty() {
        return Ok(RawHttpResponse {
            status,
            headers,
            content_type,
            body: Bytes::new(),
        });
    }
    let body_bytes = if is_chunked {
        decode_chunked(raw_body)
    } else {
        raw_body.to_vec()
    };

    let decoded = match content_encoding.trim() {
        "gzip" | "x-gzip" => decompress_gzip(&body_bytes).unwrap_or(body_bytes),
        "deflate" => decompress_zlib(&body_bytes)
            .or_else(|_| decompress_deflate(&body_bytes))
            .unwrap_or(body_bytes),
        _ => body_bytes,
    };

    Ok(RawHttpResponse {
        status,
        headers,
        content_type,
        body: Bytes::from(decoded),
    })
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
    let mime = meta
        .trim_end_matches(";base64")
        .trim();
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
    })
}
