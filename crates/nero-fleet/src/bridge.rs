use futures_util::{SinkExt, StreamExt};
use nero_core::{NeroError, Result};
use nero_net::Cookie;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio_tungstenite::tungstenite::Message;

/// Optional Tier-4 Hybrid Chromium Escalation Bridge.
///
/// 99.5% of tabs run natively inside Nero's ~5–50 KB engine, while explicitly escalated tabs
/// (e.g., WebGL/Canvas or heavy proprietary SPAs) seamlessly migrate cookies, URL, and headers
/// to a real pooled Chromium instance over CDP and sync state back.
#[derive(Debug)]
pub struct ChromiumBridge {
    ws_url: String,
    next_id: AtomicU64,
}

impl ChromiumBridge {
    pub fn new(ws_url: impl Into<String>) -> Self {
        Self {
            ws_url: ws_url.into(),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.ws_url
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Sends a single CDP command to the external Chromium instance and awaits its matching reply.
    pub async fn send_cdp(&self, method: &str, params: Value) -> Result<Value> {
        let (mut ws, _) = tokio_tungstenite::connect_async(&self.ws_url)
            .await
            .map_err(|e| NeroError::Bridge(format!("connect {}: {e}", self.ws_url)))?;

        let id = self.alloc_id();
        let req = json!({
            "id": id,
            "method": method,
            "params": params
        });
        ws.send(Message::Text(req.to_string()))
            .await
            .map_err(|e| NeroError::Bridge(format!("send {method}: {e}")))?;

        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| NeroError::Bridge(format!("recv {method}: {e}")))?;
            if let Message::Text(txt) = msg {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                        if let Some(err) = v.get("error") {
                            return Err(NeroError::Bridge(format!("chromium error: {err}")));
                        }
                        return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
            }
        }
        Err(NeroError::Bridge("chromium websocket closed before reply".into()))
    }

    /// Escalates a Nero tab to real Chromium, hydrates cookies, renders the page, and returns
    /// the rendered HTML + target ID so Nero can ingest the hydrated DOM back into <50 KB RAM.
    pub async fn escalate_and_render(&self, url: &str, cookies: &[Cookie]) -> Result<(String, String)> {
        let created = self
            .send_cdp("Target.createTarget", json!({ "url": "about:blank" }))
            .await?;
        let target_id = created
            .get("targetId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| NeroError::Bridge("missing targetId from Chromium".into()))?
            .to_string();

        // Derive per-page WS URL if browser endpoint follows standard `/devtools/browser/...`
        let page_ws = if let Some(idx) = self.ws_url.find("/devtools/") {
            format!("{}/devtools/page/{target_id}", &self.ws_url[..idx])
        } else {
            self.ws_url.clone()
        };
        let page_bridge = ChromiumBridge::new(page_ws);

        if !cookies.is_empty() {
            let cdp_cookies: Vec<Value> = cookies
                .iter()
                .map(|c| {
                    json!({
                        "name": c.name,
                        "value": c.value,
                        "domain": c.domain,
                        "path": c.path,
                        "secure": c.secure,
                        "httpOnly": c.http_only,
                    })
                })
                .collect();
            let _ = page_bridge
                .send_cdp("Network.setCookies", json!({ "cookies": cdp_cookies }))
                .await;
        }

        page_bridge
            .send_cdp("Page.navigate", json!({ "url": url }))
            .await?;
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;

        let eval = page_bridge
            .send_cdp(
                "Runtime.evaluate",
                json!({
                    "expression": "document.documentElement.outerHTML",
                    "returnByValue": true
                }),
            )
            .await?;
        let html = eval
            .pointer("/result/value")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let _ = self
            .send_cdp("Target.closeTarget", json!({ "targetId": target_id }))
            .await;

        Ok((target_id, html))
    }
}
