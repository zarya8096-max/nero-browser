use bytes::Bytes;
use futures_util::future::BoxFuture;
use nero_net::{compile_glob, FetchRequest, InterceptDecision, RequestInterceptor, ResourceType};
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot};

#[derive(Debug, Clone)]
pub struct StoredResponseBody {
    pub body: Bytes,
    pub is_binary: bool,
    pub mime_type: String,
}

impl StoredResponseBody {
    pub fn from_bytes(bytes: Bytes, mime_type: String) -> Self {
        let low = mime_type.to_ascii_lowercase();
        let text_like = low.contains("text")
            || low.contains("json")
            || low.contains("javascript")
            || low.contains("xml")
            || low.contains("svg")
            || low.contains("mpegurl")
            || low.contains("html");
        let is_binary = !text_like && std::str::from_utf8(&bytes).is_err();
        Self {
            body: bytes,
            is_binary,
            mime_type,
        }
    }
}

/// Real-time browser lifecycle events streamed to CDP WebSocket subscribers.
#[derive(Debug, Clone, Serialize)]
pub enum BrowserEvent {
    NetworkRequestWillBeSent {
        tab_id: String,
        request_id: String,
        url: String,
        method: String,
        headers: HashMap<String, String>,
        resource_type: String,
    },
    NetworkResponseReceived {
        tab_id: String,
        request_id: String,
        url: String,
        status: u16,
        mime_type: String,
        protocol: String,
        remote_ip: Option<String>,
        headers: HashMap<String, String>,
        resource_type: String,
    },
    NetworkLoadingFinished {
        tab_id: String,
        request_id: String,
        encoded_bytes: usize,
    },
    NetworkLoadingFailed {
        tab_id: String,
        request_id: String,
        error_text: String,
        resource_type: String,
    },
    FetchRequestPaused {
        request_id: String,
        url: String,
        method: String,
        headers: HashMap<String, String>,
        resource_type: String,
    },
    PageFrameStartedLoading {
        tab_id: String,
    },
    PageFrameNavigated {
        tab_id: String,
        url: String,
        loader_id: String,
    },
    PageDomContentEventFired {
        tab_id: String,
    },
    PageLoadEventFired {
        tab_id: String,
    },
    PageFrameStoppedLoading {
        tab_id: String,
    },
    PageDialogOpening {
        tab_id: String,
        kind: String,
        message: String,
        default_prompt: Option<String>,
    },
    RuntimeConsoleApiCalled {
        tab_id: String,
        level: String,
        text: String,
        timestamp_ms: u64,
    },
    RuntimeExceptionThrown {
        tab_id: String,
        text: String,
    },
    RuntimeBindingCalled {
        tab_id: String,
        name: String,
        payload: String,
    },
    TargetCreated {
        tab_id: String,
        url: String,
        context_id: String,
    },
    TargetDestroyed {
        tab_id: String,
    },
}

struct FetchRule {
    regex: Option<Regex>,
    raw: String,
    resource_type: Option<String>,
}

impl FetchRule {
    fn matches(&self, url: &str, rtype: &str) -> bool {
        if let Some(rt) = &self.resource_type {
            if !rt.eq_ignore_ascii_case(rtype) {
                return false;
            }
        }
        if let Some(re) = &self.regex {
            re.is_match(url)
        } else {
            url.contains(&self.raw)
        }
    }
}

/// Real CDP `Fetch` interception hub: pauses matching requests, emits `Fetch.requestPaused`,
/// and resumes when the CDP client calls `continueRequest` / `failRequest` / `fulfillRequest`.
pub struct FetchInterceptorHub {
    enabled: RwLock<bool>,
    patterns: RwLock<Vec<FetchRule>>,
    pending: Mutex<HashMap<String, oneshot::Sender<InterceptDecision>>>,
    events: broadcast::Sender<BrowserEvent>,
    seq: AtomicU64,
}

impl FetchInterceptorHub {
    pub fn new(events: broadcast::Sender<BrowserEvent>) -> Self {
        Self {
            enabled: RwLock::new(false),
            patterns: RwLock::new(Vec::new()),
            pending: Mutex::new(HashMap::new()),
            events,
            seq: AtomicU64::new(1),
        }
    }

    pub fn enable(&self, patterns: Vec<(String, Option<String>)>) {
        let compiled = if patterns.is_empty() {
            vec![FetchRule {
                regex: compile_glob("*"),
                raw: "*".into(),
                resource_type: None,
            }]
        } else {
            patterns
                .into_iter()
                .map(|(pat, rt)| FetchRule {
                    regex: compile_glob(&pat),
                    raw: pat,
                    resource_type: rt,
                })
                .collect()
        };
        *self.patterns.write() = compiled;
        *self.enabled.write() = true;
    }

    pub fn disable(&self) {
        *self.enabled.write() = false;
        self.patterns.write().clear();
        let waiters: Vec<_> = self.pending.lock().drain().collect();
        for (_, tx) in waiters {
            let _ = tx.send(InterceptDecision::Continue {
                url: None,
                method: None,
                headers: None,
                post_data: None,
            });
        }
    }

    pub fn is_enabled(&self) -> bool {
        *self.enabled.read()
    }

    pub fn resolve(&self, request_id: &str, decision: InterceptDecision) -> bool {
        if let Some(tx) = self.pending.lock().remove(request_id) {
            tx.send(decision).is_ok()
        } else {
            false
        }
    }
}

impl RequestInterceptor for FetchInterceptorHub {
    fn on_request<'a>(
        &'a self,
        req: &'a FetchRequest,
        resource_type: ResourceType,
    ) -> BoxFuture<'a, Option<InterceptDecision>> {
        Box::pin(async move {
            if !*self.enabled.read() {
                return None;
            }
            let rt_str = resource_type.as_cdp_str();
            let matched = self
                .patterns
                .read()
                .iter()
                .any(|p| p.matches(&req.url, rt_str));
            if !matched {
                return None;
            }

            let req_id = format!("interception-{}", self.seq.fetch_add(1, Ordering::Relaxed));
            let (tx, rx) = oneshot::channel();
            self.pending.lock().insert(req_id.clone(), tx);

            let _ = self.events.send(BrowserEvent::FetchRequestPaused {
                request_id: req_id.clone(),
                url: req.url.clone(),
                method: req.method.clone(),
                headers: req.headers.iter().cloned().collect(),
                resource_type: rt_str.into(),
            });

            match tokio::time::timeout(Duration::from_secs(15), rx).await {
                Ok(Ok(decision)) => Some(decision),
                _ => {
                    self.pending.lock().remove(&req_id);
                    None
                }
            }
        })
    }
}
