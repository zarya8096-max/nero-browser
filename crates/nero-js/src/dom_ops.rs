use base64::Engine;
use nero_core::{intern_lower, sym, BrowserProfile};
use nero_dom::{Document, NodeId, NodeKind};
use nero_layout::LayoutTree;
use nero_style::{matches_selector, query_selector, query_selector_all, StyleEngine, StyleTree, Stylesheet};
use ring::{aead, digest as ring_digest, hmac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use url::Url;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsoleEntry {
    pub level: String,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsDialog {
    pub kind: String, // "alert" | "confirm" | "prompt"
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_prompt: Option<String>,
    pub accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct JsNetRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub is_xhr: bool,
}

#[derive(Debug, Clone)]
pub struct JsNetResponse {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Host network bridge invoked when page JS calls `fetch()`, `XMLHttpRequest`, or `WebSocket`.
pub trait JsNetHandler: Send + Sync {
    fn fetch(&self, req: JsNetRequest) -> std::result::Result<JsNetResponse, String>;

    fn ws_open(&self, _url: &str) -> std::result::Result<u64, String> {
        Err("WebSocket handler not configured".into())
    }

    fn ws_send(&self, _id: u64, _data: &str, _is_binary: bool) -> std::result::Result<(), String> {
        Err("WebSocket handler not configured".into())
    }

    fn ws_poll(&self, _id: u64) -> JsonValue {
        json!({
            "ready_state": 3,
            "messages": [],
            "close_code": 1006,
            "close_reason": "unavailable",
            "error": "WebSocket handler not configured"
        })
    }

    fn ws_close(&self, _id: u64) {}
}

/// Pending DOM mutation recorded for `MutationObserver` delivery.
#[derive(Debug, Clone, Serialize)]
pub struct MutationRecord {
    #[serde(rename = "type")]
    pub kind: String, // "childList" | "attributes" | "characterData"
    #[serde(rename = "targetId")]
    pub target_id: u32,
    #[serde(rename = "attributeName", skip_serializing_if = "Option::is_none")]
    pub attribute_name: Option<String>,
    #[serde(rename = "addedIds")]
    pub added_ids: Vec<u32>,
    #[serde(rename = "removedIds")]
    pub removed_ids: Vec<u32>,
}

/// Self-contained host bridge owned inside `Rc<RefCell<HostBridge>>` for the lifetime of
/// a QuickJS execution — zero unsafe pointers, and swapped cleanly back into `JsHostState`.
pub struct HostBridge {
    pub doc: Document,
    pub url: String,
    pub profile: BrowserProfile,
    pub local_storage: HashMap<String, String>,
    pub session_storage: HashMap<String, String>,
    pub cookies_header: String,
    pub set_cookies: Vec<String>,
    pub console: Vec<ConsoleEntry>,
    pub navigated_to: Option<String>,
    pub dialogs: Vec<JsDialog>,
    pub dialog_accept: bool,
    pub dialog_prompt_reply: Option<String>,
    pub external_sheets: Vec<Arc<Stylesheet>>,
    pub net_handler: Option<Arc<dyn JsNetHandler>>,
    pub fetch_count: usize,
    pub max_fetches: usize,
    pub mutations: Vec<MutationRecord>,
    pub started_at: Instant,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub history_urls: Vec<String>,
    pub history_index: usize,
    pub doc_version: u64,
    pub doc_dirty: bool,
    pub storage_dirty: bool,
    pub cached_layout_version: u64,
    pub cached_styles: Option<StyleTree>,
    pub cached_layout: Option<LayoutTree>,
    pub binding_events: Vec<(String, String)>,
    pub idb_store: HashMap<String, JsonValue>,
    pub idb_dirty: bool,
    pub cache_store: HashMap<String, JsonValue>,
    pub cache_dirty: bool,
    pub frames: Vec<JsonValue>,
}

impl HostBridge {
    pub fn ensure_layout(&mut self) -> (&StyleTree, &LayoutTree) {
        if self.cached_layout_version != self.doc_version
            || self.cached_styles.is_none()
            || self.cached_layout.is_none()
        {
            let styles = StyleEngine::compute(&self.doc, &self.external_sheets, self.profile.viewport);
            let layout = LayoutTree::compute(&self.doc, &styles, self.profile.viewport);
            self.cached_styles = Some(styles);
            self.cached_layout = Some(layout);
            self.cached_layout_version = self.doc_version;
        }
        (
            self.cached_styles.as_ref().unwrap(),
            self.cached_layout.as_ref().unwrap(),
        )
    }

    pub fn invalidate_layout(&mut self) {
        self.doc_version = self.doc_version.wrapping_add(1);
        self.doc_dirty = true;
    }

    pub fn dispatch(&mut self, op: &str, args_json: &str) -> String {
        let args: JsonValue = serde_json::from_str(args_json).unwrap_or(JsonValue::Null);
        let res = self.dispatch_inner(op, &args);
        serde_json::to_string(&res).unwrap_or_else(|_| "null".into())
    }

    fn dispatch_inner(&mut self, op: &str, args: &JsonValue) -> JsonValue {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let nid = |k: &str| -> Option<NodeId> {
            args.get(k).and_then(|v| v.as_u64()).map(|n| NodeId(n as u32))
        };

        match op {
            // ---------- Profile & Environment ----------
            "env" => {
                let parsed = Url::parse(&self.url).ok();
                json!({
                    "url": self.url,
                    "protocol": parsed.as_ref().map(|u| format!("{}:", u.scheme())).unwrap_or_default(),
                    "hostname": parsed.as_ref().and_then(|u| u.host_str()).unwrap_or(""),
                    "host": parsed.as_ref().map(|u| match u.port() {
                        Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
                        None => u.host_str().unwrap_or("").to_string(),
                    }).unwrap_or_default(),
                    "port": parsed.as_ref().and_then(|u| u.port()).map(|p| p.to_string()).unwrap_or_default(),
                    "pathname": parsed.as_ref().map(|u| u.path().to_string()).unwrap_or_else(|| "/".into()),
                    "search": parsed.as_ref().and_then(|u| u.query().map(|q| format!("?{q}"))).unwrap_or_default(),
                    "hash": parsed.as_ref().and_then(|u| u.fragment().map(|f| format!("#{f}"))).unwrap_or_default(),
                    "origin": parsed.as_ref().map(|u| u.origin().ascii_serialization()).unwrap_or_default(),
                    "ua": self.profile.user_agent,
                    "platform": self.profile.platform,
                    "vendor": self.profile.vendor,
                    "locale": self.profile.locale,
                    "timezone": self.profile.timezone,
                    "chromeVersion": self.profile.chrome_version,
                    "hardwareConcurrency": self.profile.hardware_concurrency,
                    "deviceMemory": self.profile.device_memory,
                    "width": self.profile.viewport.width,
                    "height": self.profile.viewport.height,
                    "dsf": self.profile.viewport.device_scale_factor,
                    "isMobile": self.profile.viewport.is_mobile,
                    "hasTouch": self.profile.viewport.has_touch,
                    "prefersDark": self.profile.viewport.prefers_dark,
                    "printMedia": self.profile.viewport.print_media,
                    "secChUa": self.profile.sec_ch_ua,
                    "secChUaMobile": self.profile.sec_ch_ua_mobile,
                    "secChUaPlatform": self.profile.sec_ch_ua_platform,
                    "scrollX": self.scroll_x,
                    "scrollY": self.scroll_y,
                    "historyLen": self.history_urls.len().max(1),
                })
            }
            "perfNow" => json!(self.started_at.elapsed().as_secs_f64() * 1000.0),
            "console" => {
                let level = s("level").to_string();
                let text = s("text").to_string();
                self.console.push(ConsoleEntry {
                    level,
                    text,
                    timestamp_ms: now_ms(),
                });
                JsonValue::Null
            }
            "dialog" => {
                let kind = s("kind").to_string();
                let message = s("message").to_string();
                let default_prompt = args.get("default").and_then(|v| v.as_str()).map(|x| x.to_string());
                let accepted = self.dialog_accept;
                let response_text = if kind == "prompt" {
                    if accepted {
                        self.dialog_prompt_reply.clone().or_else(|| default_prompt.clone()).or_else(|| Some(String::new()))
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.dialogs.push(JsDialog {
                    kind,
                    message,
                    default_prompt,
                    accepted,
                    response_text: response_text.clone(),
                });
                match response_text {
                    Some(t) => json!({ "accepted": accepted, "text": t }),
                    None => json!({ "accepted": accepted, "text": JsonValue::Null }),
                }
            }

            // ---------- Location & History ----------
            "navigate" => {
                let target = s("url");
                let resolved = Url::parse(&self.url)
                    .ok()
                    .and_then(|b| b.join(target).ok())
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| target.to_string());
                self.navigated_to = Some(resolved.clone());
                self.url = resolved.clone();
                json!(resolved)
            }
            "historyPush" | "historyReplace" => {
                let target = s("url");
                if !target.is_empty() {
                    if let Ok(resolved) = Url::parse(&self.url).and_then(|b| b.join(target)) {
                        let s = resolved.to_string();
                        if op == "historyPush" {
                            self.history_urls.truncate(self.history_index + 1);
                            self.history_urls.push(s.clone());
                            self.history_index = self.history_urls.len().saturating_sub(1);
                        } else if let Some(slot) = self.history_urls.get_mut(self.history_index) {
                            *slot = s.clone();
                        } else {
                            self.history_urls.push(s.clone());
                            self.history_index = 0;
                        }
                        self.url = s;
                    }
                }
                json!({ "url": self.url, "length": self.history_urls.len().max(1) })
            }
            "scrollTo" => {
                self.scroll_x = args.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0).max(0.0) as f32;
                self.scroll_y = args.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0).max(0.0) as f32;
                JsonValue::Null
            }

            // ---------- Cookies & Storage ----------
            "getCookie" => json!(self.cookies_header),
            "setCookie" => {
                let raw = s("value").to_string();
                self.set_cookies.push(raw.clone());
                // Immediately reflect simple `name=value` into cookies_header for same-script reads
                if let Some((k, v)) = raw.split(';').next().and_then(|p| p.split_once('=')) {
                    let k = k.trim();
                    let v = v.trim();
                    let mut pairs: Vec<(String, String)> = self
                        .cookies_header
                        .split(';')
                        .filter_map(|p| {
                            let (pk, pv) = p.split_once('=')?;
                            Some((pk.trim().to_string(), pv.trim().to_string()))
                        })
                        .filter(|(pk, _)| pk != k)
                        .collect();
                    pairs.push((k.to_string(), v.to_string()));
                    self.cookies_header = pairs
                        .into_iter()
                        .map(|(pk, pv)| format!("{pk}={pv}"))
                        .collect::<Vec<_>>()
                        .join("; ");
                }
                JsonValue::Null
            }
            "storageGet" => {
                let map = if s("kind") == "session" {
                    &self.session_storage
                } else {
                    &self.local_storage
                };
                match map.get(s("key")) {
                    Some(v) => json!(v),
                    None => JsonValue::Null,
                }
            }
            "storageSet" => {
                let k = s("key").to_string();
                let v = s("value").to_string();
                let map = if s("kind") == "session" {
                    &mut self.session_storage
                } else {
                    &mut self.local_storage
                };
                map.insert(k, v);
                self.storage_dirty = true;
                JsonValue::Null
            }
            "storageRemove" => {
                let map = if s("kind") == "session" {
                    &mut self.session_storage
                } else {
                    &mut self.local_storage
                };
                map.remove(s("key"));
                self.storage_dirty = true;
                JsonValue::Null
            }
            "storageClear" => {
                let map = if s("kind") == "session" {
                    &mut self.session_storage
                } else {
                    &mut self.local_storage
                };
                map.clear();
                self.storage_dirty = true;
                JsonValue::Null
            }
            "storageKeys" => {
                let map = if s("kind") == "session" {
                    &self.session_storage
                } else {
                    &self.local_storage
                };
                json!(map.keys().cloned().collect::<Vec<_>>())
            }

            // ---------- Encoding / Crypto / URL ----------
            "btoa" => {
                json!(base64::engine::general_purpose::STANDARD.encode(s("text").as_bytes()))
            }
            "atob" => {
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(s("text").trim().as_bytes())
                    .unwrap_or_default();
                json!(String::from_utf8_lossy(&decoded).into_owned())
            }
            "randomUUID" => json!(Uuid::new_v4().to_string()),
            "randomBytes" => {
                let len = args.get("len").and_then(|v| v.as_u64()).unwrap_or(0).min(65536) as usize;
                let mut out = Vec::with_capacity(len);
                while out.len() < len {
                    out.extend_from_slice(Uuid::new_v4().as_bytes());
                }
                out.truncate(len);
                json!(out)
            }
            "cryptoDigest" => {
                let algo = s("algo").to_ascii_uppercase().replace('_', "-");
                let bytes = args
                    .get("dataB64")
                    .and_then(|v| v.as_str())
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .unwrap_or_default();
                let alg_ref = match algo.as_str() {
                    "SHA-1" | "SHA1" => Some(&ring_digest::SHA1_FOR_LEGACY_USE_ONLY),
                    "SHA-256" | "SHA256" => Some(&ring_digest::SHA256),
                    "SHA-384" | "SHA384" => Some(&ring_digest::SHA384),
                    "SHA-512" | "SHA512" => Some(&ring_digest::SHA512),
                    _ => None,
                };
                match alg_ref {
                    Some(a) => {
                        let d = ring_digest::digest(a, &bytes);
                        json!({ "ok": true, "b64": base64::engine::general_purpose::STANDARD.encode(d.as_ref()) })
                    }
                    None => json!({ "ok": false, "error": format!("unsupported digest algorithm: {algo}") }),
                }
            }
            "cryptoHmac" => {
                let op_name = s("op");
                let hash_name = s("hash").to_ascii_uppercase().replace('_', "-");
                let key_bytes = args
                    .get("keyB64")
                    .and_then(|v| v.as_str())
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .unwrap_or_default();
                let data_bytes = args
                    .get("dataB64")
                    .and_then(|v| v.as_str())
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .unwrap_or_default();
                let alg = match hash_name.as_str() {
                    "SHA-1" | "SHA1" => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
                    "SHA-384" | "SHA384" => hmac::HMAC_SHA384,
                    "SHA-512" | "SHA512" => hmac::HMAC_SHA512,
                    _ => hmac::HMAC_SHA256,
                };
                let key = hmac::Key::new(alg, &key_bytes);
                if op_name == "verify" {
                    let sig = args
                        .get("sigB64")
                        .and_then(|v| v.as_str())
                        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                        .unwrap_or_default();
                    json!({ "ok": true, "valid": hmac::verify(&key, &data_bytes, &sig).is_ok() })
                } else {
                    let sig = hmac::sign(&key, &data_bytes);
                    json!({ "ok": true, "b64": base64::engine::general_purpose::STANDARD.encode(sig.as_ref()) })
                }
            }
            "cryptoAesGcm" => {
                let op_name = s("op");
                let key_bytes = args
                    .get("keyB64")
                    .and_then(|v| v.as_str())
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .unwrap_or_default();
                let iv_bytes = args
                    .get("ivB64")
                    .and_then(|v| v.as_str())
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .unwrap_or_default();
                let aad_bytes = args
                    .get("aadB64")
                    .and_then(|v| v.as_str())
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .unwrap_or_default();
                let mut data = args
                    .get("dataB64")
                    .and_then(|v| v.as_str())
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .unwrap_or_default();
                let alg = match key_bytes.len() {
                    16 => &aead::AES_128_GCM,
                    32 => &aead::AES_256_GCM,
                    n => return json!({ "ok": false, "error": format!("invalid AES-GCM key length: {n}") }),
                };
                if iv_bytes.len() != 12 {
                    return json!({ "ok": false, "error": "AES-GCM requires a 12-byte IV" });
                }
                let Ok(unbound) = aead::UnboundKey::new(alg, &key_bytes) else {
                    return json!({ "ok": false, "error": "failed to construct AES-GCM key" });
                };
                let key = aead::LessSafeKey::new(unbound);
                let Ok(nonce) = aead::Nonce::try_assume_unique_for_key(&iv_bytes) else {
                    return json!({ "ok": false, "error": "invalid AES-GCM nonce" });
                };
                let aad = aead::Aad::from(aad_bytes.as_slice());
                if op_name == "decrypt" {
                    match key.open_in_place(nonce, aad, &mut data) {
                        Ok(pt) => json!({ "ok": true, "b64": base64::engine::general_purpose::STANDARD.encode(pt) }),
                        Err(_) => json!({ "ok": false, "error": "AES-GCM authentication failed" }),
                    }
                } else {
                    match key.seal_in_place_append_tag(nonce, aad, &mut data) {
                        Ok(()) => json!({ "ok": true, "b64": base64::engine::general_purpose::STANDARD.encode(&data) }),
                        Err(_) => json!({ "ok": false, "error": "AES-GCM encryption failed" }),
                    }
                }
            }
            "idbList" => {
                let names: Vec<JsonValue> = self
                    .idb_store
                    .iter()
                    .map(|(k, v)| {
                        let ver = v.get("version").and_then(|x| x.as_u64()).unwrap_or(1);
                        json!({ "name": k, "version": ver })
                    })
                    .collect();
                json!(names)
            }
            "idbLoad" => self
                .idb_store
                .get(s("name"))
                .cloned()
                .unwrap_or(JsonValue::Null),
            "idbSave" => {
                let name = s("name").to_string();
                if let Some(data) = args.get("data").cloned() {
                    self.idb_store.insert(name, data);
                    self.idb_dirty = true;
                }
                json!(true)
            }
            "idbDelete" => {
                let removed = self.idb_store.remove(s("name")).is_some();
                if removed {
                    self.idb_dirty = true;
                }
                json!(removed)
            }
            "cacheKeys" => {
                let keys: Vec<&String> = self.cache_store.keys().collect();
                json!(keys)
            }
            "cacheLoad" => self
                .cache_store
                .get(s("name"))
                .cloned()
                .unwrap_or(JsonValue::Null),
            "cacheSave" => {
                let name = s("name").to_string();
                if let Some(data) = args.get("data").cloned() {
                    self.cache_store.insert(name, data);
                    self.cache_dirty = true;
                }
                json!(true)
            }
            "cacheDelete" => {
                let removed = self.cache_store.remove(s("name")).is_some();
                if removed {
                    self.cache_dirty = true;
                }
                json!(removed)
            }
            "frameList" => json!(self.frames),
            "frameInfo" => {
                let target = s("url");
                let fid = s("id");
                self.frames
                    .iter()
                    .find(|f| {
                        (!target.is_empty() && f.get("url").and_then(|v| v.as_str()) == Some(target))
                            || (!fid.is_empty() && f.get("id").and_then(|v| v.as_str()) == Some(fid))
                    })
                    .cloned()
                    .unwrap_or(JsonValue::Null)
            }
            "wsOpen" => {
                let Some(handler) = self.net_handler.clone() else {
                    return json!({ "ok": false, "error": "network handler not configured" });
                };
                let raw_url = s("url");
                let resolved = Url::parse(&self.url)
                    .ok()
                    .and_then(|b| b.join(raw_url).ok())
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| raw_url.to_string());
                match handler.ws_open(&resolved) {
                    Ok(id) => json!({ "ok": true, "id": id, "url": resolved }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
            "wsSend" => {
                let Some(handler) = self.net_handler.clone() else {
                    return json!({ "ok": false, "error": "network handler not configured" });
                };
                let id = args.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                let data = s("data");
                let is_bin = args.get("isBinary").and_then(|v| v.as_bool()).unwrap_or(false);
                match handler.ws_send(id, data, is_bin) {
                    Ok(()) => json!({ "ok": true }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
            "wsPoll" => {
                let Some(handler) = self.net_handler.clone() else {
                    return json!({ "ready_state": 3, "messages": [], "close_code": 1006, "close_reason": "", "error": null });
                };
                let id = args.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                handler.ws_poll(id)
            }
            "wsClose" => {
                if let Some(handler) = self.net_handler.clone() {
                    let id = args.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    handler.ws_close(id);
                }
                json!(true)
            }
            "bindingCall" => {
                let name = s("name").to_string();
                let payload = s("payload").to_string();
                if self.binding_events.len() < 256 {
                    self.binding_events.push((name, payload));
                }
                JsonValue::Null
            }
            "parseUrl" => {
                let raw = s("url");
                let base = args.get("base").and_then(|v| v.as_str());
                let parsed = if let Some(b) = base.filter(|x| !x.is_empty()) {
                    Url::parse(b).and_then(|bu| bu.join(raw))
                } else {
                    Url::parse(raw)
                };
                match parsed {
                    Ok(u) => {
                        let pairs: Vec<(String, String)> = u
                            .query_pairs()
                            .map(|(k, v)| (k.into_owned(), v.into_owned()))
                            .collect();
                        json!({
                            "ok": true,
                            "href": u.to_string(),
                            "protocol": format!("{}:", u.scheme()),
                            "hostname": u.host_str().unwrap_or(""),
                            "host": match u.port() {
                                Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
                                None => u.host_str().unwrap_or("").to_string(),
                            },
                            "port": u.port().map(|p| p.to_string()).unwrap_or_default(),
                            "pathname": u.path(),
                            "search": u.query().map(|q| format!("?{q}")).unwrap_or_default(),
                            "hash": u.fragment().map(|f| format!("#{f}")).unwrap_or_default(),
                            "origin": u.origin().ascii_serialization(),
                            "params": pairs,
                        })
                    }
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            }

            // ---------- Document Queries & Creation ----------
            "docProp" => match s("prop") {
                "title" => json!(self.doc.title()),
                "body" => self.doc.body().map(|id| json!(id.0)).unwrap_or(JsonValue::Null),
                "head" => self.doc.head().map(|id| json!(id.0)).unwrap_or(JsonValue::Null),
                "documentElement" => self.doc.document_element().map(|id| json!(id.0)).unwrap_or(JsonValue::Null),
                "activeElement" => self
                    .doc
                    .focused_node
                    .or_else(|| self.doc.body())
                    .map(|id| json!(id.0))
                    .unwrap_or(JsonValue::Null),
                "links" => json!(self
                    .doc
                    .descendants(self.doc.root())
                    .filter(|&id| self.doc.node(id).tag == sym::A && self.doc.has_attr(id, sym::HREF))
                    .map(|id| id.0)
                    .collect::<Vec<_>>()),
                "images" => json!(self
                    .doc
                    .descendants(self.doc.root())
                    .filter(|&id| self.doc.node(id).tag == sym::IMG)
                    .map(|id| id.0)
                    .collect::<Vec<_>>()),
                "forms" => json!(self
                    .doc
                    .descendants(self.doc.root())
                    .filter(|&id| self.doc.node(id).tag == sym::FORM)
                    .map(|id| id.0)
                    .collect::<Vec<_>>()),
                "scripts" => json!(self
                    .doc
                    .descendants(self.doc.root())
                    .filter(|&id| self.doc.node(id).tag == sym::SCRIPT)
                    .map(|id| id.0)
                    .collect::<Vec<_>>()),
                _ => JsonValue::Null,
            },
            "setDocTitle" => {
                self.doc.set_title(s("value"));
                self.doc_dirty = true;
                JsonValue::Null
            }
            "getElementById" => self
                .doc
                .get_element_by_id(s("id"))
                .map(|id| json!(id.0))
                .unwrap_or(JsonValue::Null),
            "querySelector" => {
                let root = nid("root").unwrap_or_else(|| self.doc.root());
                query_selector(&self.doc, root, s("selector"))
                    .ok()
                    .flatten()
                    .map(|id| json!(id.0))
                    .unwrap_or(JsonValue::Null)
            }
            "querySelectorAll" => {
                let root = nid("root").unwrap_or_else(|| self.doc.root());
                let found: Vec<u32> = query_selector_all(&self.doc, root, s("selector"))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|id| id.0)
                    .collect();
                json!(found)
            }
            "getElementsByTagName" => {
                let root = nid("root").unwrap_or_else(|| self.doc.root());
                let tag_str = s("tag");
                let tag = intern_lower(tag_str);
                let found: Vec<u32> = self
                    .doc
                    .descendants(root)
                    .filter(|&d| {
                        self.doc.node(d).kind == NodeKind::Element
                            && (tag_str == "*" || self.doc.node(d).tag == tag)
                    })
                    .map(|d| d.0)
                    .collect();
                json!(found)
            }
            "getElementsByClassName" => {
                let root = nid("root").unwrap_or_else(|| self.doc.root());
                let cls = s("className");
                let found: Vec<u32> = self
                    .doc
                    .descendants(root)
                    .filter(|&d| self.doc.node(d).kind == NodeKind::Element && self.doc.has_class(d, cls))
                    .map(|d| d.0)
                    .collect();
                json!(found)
            }
            "getElementsByName" => {
                let name = s("name");
                let found: Vec<u32> = self
                    .doc
                    .descendants(self.doc.root())
                    .filter(|&d| {
                        self.doc.node(d).kind == NodeKind::Element
                            && self.doc.get_attr(d, sym::NAME) == Some(name)
                    })
                    .map(|d| d.0)
                    .collect();
                json!(found)
            }
            "createElement" => json!(self.doc.create_element(intern_lower(s("tag"))).0),
            "createTextNode" => json!(self.doc.create_text(s("text")).0),
            "createComment" => json!(self.doc.create_text("").0),
            "docWrite" => {
                if let Some(body) = self.doc.body() {
                    let prev = self.doc.inner_html(body);
                    self.doc.set_inner_html(body, &format!("{prev}{}", s("html")));
                    self.record_mutation("childList", body.0, None, Vec::new(), Vec::new());
                }
                JsonValue::Null
            }
            "parseHtml" => {
                let parsed = nero_dom::parse_html(s("html"));
                // Return lightweight serialized outer HTML so JS DOMParser constructs isolated document
                let mut html_out = String::new();
                if let Some(root) = parsed.document_element() {
                    html_out = parsed.outer_html(root);
                }
                json!(html_out)
            }

            // ---------- Node Properties & Mutations ----------
            "nodeInfo" => {
                let Some(id) = nid("id") else { return JsonValue::Null };
                let Some(n) = self.doc.get(id) else { return JsonValue::Null };
                let node_type = match n.kind {
                    NodeKind::Document => 9,
                    NodeKind::Element => 1,
                    NodeKind::Text => 3,
                    NodeKind::Comment => 8,
                    NodeKind::Doctype => 10,
                };
                let tag = n.tag.as_str();
                let mut attrs = serde_json::Map::new();
                if n.kind == NodeKind::Element {
                    for (k, v) in self.doc.attrs_iter(id) {
                        attrs.insert(k.as_str().to_string(), json!(v));
                    }
                }
                json!({
                    "id": id.0,
                    "nodeType": node_type,
                    "tagName": if n.kind == NodeKind::Element { tag.to_ascii_uppercase() } else { match n.kind {
                        NodeKind::Document => "#document".into(),
                        NodeKind::Text => "#text".into(),
                        NodeKind::Comment => "#comment".into(),
                        _ => "".into(),
                    }},
                    "localName": if n.kind == NodeKind::Element { tag } else { "" },
                    "parentId": n.parent.map(|p| p.0),
                    "nodeValue": if n.kind == NodeKind::Text || n.kind == NodeKind::Comment { self.doc.node_text(id) } else { "" },
                    "textContent": self.doc.text_content(id),
                    "innerText": self.doc.inner_text(id),
                    "innerHTML": if n.kind == NodeKind::Element { self.doc.inner_html(id) } else { String::new() },
                    "outerHTML": self.doc.outer_html(id),
                    "value": self.doc.form_value(id),
                    "checked": self.doc.is_checked(id),
                    "disabled": self.doc.is_disabled(id),
                    "attrs": attrs,
                    "children": self.doc.element_children(id).map(|c| c.0).collect::<Vec<_>>(),
                    "childNodes": self.doc.children(id).map(|c| c.0).collect::<Vec<_>>(),
                    "prevSibling": n.prev_sibling.map(|x| x.0),
                    "nextSibling": n.next_sibling.map(|x| x.0),
                    "prevElementSibling": self.prev_element_sibling(id).map(|x| x.0),
                    "nextElementSibling": self.next_element_sibling(id).map(|x| x.0),
                })
            }
            "getAttr" => {
                let Some(id) = nid("id") else { return JsonValue::Null };
                self.doc
                    .get_attr_str(id, s("name"))
                    .map(|v| json!(v))
                    .unwrap_or(JsonValue::Null)
            }
            "setAttr" => {
                if let Some(id) = nid("id") {
                    let name = s("name");
                    self.doc.set_attr(id, intern_lower(name), s("value"));
                    self.record_mutation("attributes", id.0, Some(name.to_string()), Vec::new(), Vec::new());
                }
                JsonValue::Null
            }
            "removeAttr" => {
                if let Some(id) = nid("id") {
                    let name = s("name");
                    self.doc.remove_attr(id, intern_lower(name));
                    self.record_mutation("attributes", id.0, Some(name.to_string()), Vec::new(), Vec::new());
                }
                JsonValue::Null
            }
            "hasAttr" => {
                let Some(id) = nid("id") else { return json!(false) };
                json!(self.doc.has_attr(id, intern_lower(s("name"))))
            }
            "setText" => {
                if let Some(id) = nid("id") {
                    self.doc.set_text_content(id, s("value"));
                    self.record_mutation("characterData", id.0, None, Vec::new(), Vec::new());
                }
                JsonValue::Null
            }
            "setInnerHTML" => {
                if let Some(id) = nid("id") {
                    self.doc.set_inner_html(id, s("value"));
                    self.record_mutation("childList", id.0, None, Vec::new(), Vec::new());
                }
                JsonValue::Null
            }
            "setOuterHTML" => {
                if let Some(id) = nid("id") {
                    let parent = self.doc.get(id).and_then(|n| n.parent.map(|p| p.0)).unwrap_or(0);
                    self.doc.set_outer_html(id, s("value"));
                    self.record_mutation("childList", parent, None, Vec::new(), vec![id.0]);
                }
                JsonValue::Null
            }
            "insertAdjacentHTML" => {
                if let Some(id) = nid("id") {
                    self.doc.insert_adjacent_html(id, s("position"), s("html"));
                    self.record_mutation("childList", id.0, None, Vec::new(), Vec::new());
                }
                JsonValue::Null
            }
            "setFormValue" => {
                if let Some(id) = nid("id") {
                    self.doc.set_form_value(id, s("value").to_string());
                    self.invalidate_layout();
                }
                JsonValue::Null
            }
            "setChecked" => {
                if let Some(id) = nid("id") {
                    let v = args.get("value").and_then(|x| x.as_bool()).unwrap_or(false);
                    self.doc.set_checked(id, v);
                    self.invalidate_layout();
                }
                JsonValue::Null
            }
            "appendChild" => {
                if let (Some(parent), Some(child)) = (nid("parent"), nid("child")) {
                    self.doc.append_child(parent, child);
                    self.record_mutation("childList", parent.0, None, vec![child.0], Vec::new());
                    return json!(child.0);
                }
                JsonValue::Null
            }
            "removeChild" => {
                if let (Some(parent), Some(child)) = (nid("parent"), nid("child")) {
                    self.doc.detach_node(child);
                    self.record_mutation("childList", parent.0, None, Vec::new(), vec![child.0]);
                    return json!(child.0);
                }
                JsonValue::Null
            }
            "detach" => {
                if let Some(id) = nid("id") {
                    let parent = self.doc.get(id).and_then(|n| n.parent.map(|p| p.0)).unwrap_or(0);
                    self.doc.detach_node(id);
                    self.record_mutation("childList", parent, None, Vec::new(), vec![id.0]);
                }
                JsonValue::Null
            }
            "cloneNode" => {
                let Some(id) = nid("id") else { return JsonValue::Null };
                let deep = args.get("deep").and_then(|v| v.as_bool()).unwrap_or(false);
                if deep {
                    let html = self.doc.outer_html(id);
                    let holder = self.doc.create_element(sym::DIV);
                    self.doc.set_inner_html(holder, &html);
                    if let Some(cloned) = self.doc.children(holder).next() {
                        self.doc.detach_node(cloned);
                        self.doc.detach_node(holder);
                        return json!(cloned.0);
                    }
                    JsonValue::Null
                } else {
                    let Some(n) = self.doc.get(id).copied() else { return JsonValue::Null };
                    if n.kind == NodeKind::Text {
                        let txt = self.doc.node_text(id).to_string();
                        json!(self.doc.create_text(&txt).0)
                    } else {
                        let new_id = self.doc.create_element(n.tag);
                        let attrs: Vec<_> = self
                            .doc
                            .attrs_iter(id)
                            .map(|(k, v)| (k, v.to_string()))
                            .collect();
                        for (k, v) in attrs {
                            self.doc.set_attr(new_id, k, &v);
                        }
                        json!(new_id.0)
                    }
                }
            }
            "matches" => {
                let Some(id) = nid("id") else { return json!(false) };
                json!(matches_selector(&self.doc, id, s("selector")).unwrap_or(false))
            }
            "closest" => {
                let Some(id) = nid("id") else { return JsonValue::Null };
                let sel = s("selector");
                if matches_selector(&self.doc, id, sel).unwrap_or(false) {
                    return json!(id.0);
                }
                for anc in self.doc.ancestors(id) {
                    if self.doc.node(anc).kind == NodeKind::Element
                        && matches_selector(&self.doc, anc, sel).unwrap_or(false)
                    {
                        return json!(anc.0);
                    }
                }
                JsonValue::Null
            }
            "contains" => {
                let (Some(a), Some(b)) = (nid("id"), nid("other")) else {
                    return json!(false);
                };
                json!(a == b || self.doc.ancestors(b).any(|anc| anc == a))
            }
            "focus" => {
                if let Some(id) = nid("id") {
                    self.doc.focus(id);
                }
                JsonValue::Null
            }
            "clickPrep" => {
                if let Some(id) = nid("id") {
                    if self.doc.node(id).tag == sym::INPUT {
                        let ty = self.doc.get_attr(id, sym::TYPE).unwrap_or("");
                        if ty.eq_ignore_ascii_case("checkbox") {
                            let cur = self.doc.is_checked(id);
                            self.doc.set_checked(id, !cur);
                            self.invalidate_layout();
                        } else if ty.eq_ignore_ascii_case("radio") {
                            self.doc.select_radio(id);
                        }
                    }
                    let onclick = self.doc.get_attr_str(id, "onclick").map(|x| x.to_string());
                    let chain: Vec<u32> = std::iter::once(id)
                        .chain(self.doc.ancestors(id))
                        .map(|n| n.0)
                        .collect();
                    return json!({ "onclick": onclick, "chain": chain });
                }
                json!({ "onclick": JsonValue::Null, "chain": [] })
            }
            "ancestorChain" => {
                let Some(id) = nid("id") else { return json!([]) };
                let chain: Vec<u32> = std::iter::once(id)
                    .chain(self.doc.ancestors(id))
                    .map(|n| n.0)
                    .collect();
                json!(chain)
            }
            "rect" => {
                let Some(id) = nid("id") else {
                    return json!({"x":0,"y":0,"left":0,"top":0,"width":0,"height":0,"right":0,"bottom":0,"scrollHeight":0,"scrollWidth":0});
                };
                let (_, layout) = self.ensure_layout();
                let r = layout.get(id).map(|b| b.rect).unwrap_or_default();
                let doc_h = layout.document_height;
                let vp_w = layout.viewport.width as f32;
                json!({
                    "x": r.x,
                    "y": r.y,
                    "left": r.x,
                    "top": r.y,
                    "width": r.width,
                    "height": r.height,
                    "right": r.x + r.width,
                    "bottom": r.y + r.height,
                    "scrollHeight": doc_h,
                    "scrollWidth": vp_w,
                })
            }
            "computedStyle" => {
                let Some(id) = nid("id") else { return json!({}) };
                let (styles, _) = self.ensure_layout();
                let mut m = serde_json::Map::new();
                if let Some(st) = styles.get(id) {
                    for (k, v) in st.to_cdp_properties() {
                        if !k.starts_with("--") {
                            m.insert(camel_case(&k), json!(v));
                        }
                        m.insert(k, json!(v));
                    }
                }
                JsonValue::Object(m)
            }
            "drainMutations" => {
                let out = std::mem::take(&mut self.mutations);
                serde_json::to_value(out).unwrap_or_else(|_| json!([]))
            }

            // ---------- Live fetch() / XMLHttpRequest ----------
            "netFetch" => {
                if self.fetch_count >= self.max_fetches {
                    return json!({ "ok": false, "error": format!("fetch budget exceeded (max {})", self.max_fetches) });
                }
                let Some(handler) = self.net_handler.clone() else {
                    return json!({ "ok": false, "error": "network handler not configured for this context" });
                };
                let raw_url = s("url");
                let resolved = Url::parse(&self.url)
                    .ok()
                    .and_then(|b| b.join(raw_url).ok())
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| raw_url.to_string());
                let method = args
                    .get("method")
                    .and_then(|v| v.as_str())
                    .unwrap_or("GET")
                    .to_ascii_uppercase();
                let mut headers = Vec::new();
                if let Some(obj) = args.get("headers").and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(vs) = v.as_str() {
                            headers.push((k.clone(), vs.to_string()));
                        }
                    }
                }
                let body = args.get("bodyB64").and_then(|v| v.as_str()).and_then(|b| {
                    base64::engine::general_purpose::STANDARD.decode(b).ok()
                });
                let is_xhr = args.get("isXhr").and_then(|v| v.as_bool()).unwrap_or(false);

                self.fetch_count += 1;
                match handler.fetch(JsNetRequest {
                    url: resolved,
                    method,
                    headers,
                    body,
                    is_xhr,
                }) {
                    Ok(resp) => {
                        let body_b64 = base64::engine::general_purpose::STANDARD.encode(&resp.body);
                        let hdrs: serde_json::Map<String, JsonValue> = resp
                            .headers
                            .into_iter()
                            .map(|(k, v)| (k.to_ascii_lowercase(), json!(v)))
                            .collect();
                        json!({
                            "ok": true,
                            "url": resp.url,
                            "status": resp.status,
                            "statusText": resp.status_text,
                            "headers": hdrs,
                            "bodyB64": body_b64,
                        })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }

            _ => JsonValue::Null,
        }
    }

    fn record_mutation(
        &mut self,
        kind: &str,
        target_id: u32,
        attribute_name: Option<String>,
        added_ids: Vec<u32>,
        removed_ids: Vec<u32>,
    ) {
        if self.doc_version == self.cached_layout_version {
            self.doc_version = self.doc_version.wrapping_add(1);
        }
        self.doc_dirty = true;
        if self.mutations.len() < 1024 {
            self.mutations.push(MutationRecord {
                kind: kind.into(),
                target_id,
                attribute_name,
                added_ids,
                removed_ids,
            });
        }
    }

    fn prev_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        let mut s = self.doc.get(id)?.prev_sibling;
        while let Some(nid) = s {
            if self.doc.node(nid).kind == NodeKind::Element {
                return Some(nid);
            }
            s = self.doc.node(nid).prev_sibling;
        }
        None
    }

    fn next_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        let mut s = self.doc.get(id)?.next_sibling;
        while let Some(nid) = s {
            if self.doc.node(nid).kind == NodeKind::Element {
                return Some(nid);
            }
            s = self.doc.node(nid).next_sibling;
        }
        None
    }
}

pub fn camel_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut upper = false;
    for ch in s.chars() {
        if ch == '-' {
            upper = true;
        } else if upper {
            out.push(ch.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
