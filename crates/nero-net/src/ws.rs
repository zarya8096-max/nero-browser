use crate::ssrf::{resolve_and_validate, SecurityPolicy};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

const MAX_WS_INBOX: usize = 512;
const MAX_WS_CONNECTIONS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsIncoming {
    pub is_binary: bool,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsPollState {
    /// 0 = CONNECTING, 1 = OPEN, 2 = CLOSING, 3 = CLOSED
    pub ready_state: u8,
    pub messages: Vec<WsIncoming>,
    pub close_code: Option<u16>,
    pub close_reason: String,
    pub error: Option<String>,
}

struct WsConn {
    tx: Option<mpsc::Sender<Message>>,
    state: Arc<Mutex<WsConnInner>>,
}

struct WsConnInner {
    ready_state: u8,
    inbox: VecDeque<WsIncoming>,
    close_code: Option<u16>,
    close_reason: String,
    error: Option<String>,
}

/// Fleet-wide SSRF-checked WebSocket client hub powering `window.WebSocket` inside QuickJS.
#[derive(Default)]
pub struct WsHub {
    next_id: AtomicU64,
    conns: Mutex<HashMap<u64, WsConn>>,
}

impl WsHub {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            conns: Mutex::new(HashMap::new()),
        }
    }

    pub fn open(
        &self,
        raw_url: &str,
        policy: &SecurityPolicy,
        handle: &tokio::runtime::Handle,
    ) -> std::result::Result<u64, String> {
        let parsed = Url::parse(raw_url).map_err(|e| format!("invalid WebSocket URL: {e}"))?;
        let scheme = parsed.scheme();
        if scheme != "ws" && scheme != "wss" {
            return Err(format!("unsupported WebSocket scheme: {scheme}"));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| "missing WebSocket host".to_string())?
            .to_string();
        let port = parsed
            .port_or_known_default()
            .unwrap_or(if scheme == "wss" { 443 } else { 80 });

        {
            let conns = self.conns.lock();
            if conns.len() >= MAX_WS_CONNECTIONS {
                return Err(format!("too many open WebSockets (max {MAX_WS_CONNECTIONS})"));
            }
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, mut rx) = mpsc::channel::<Message>(128);
        let state = Arc::new(Mutex::new(WsConnInner {
            ready_state: 0,
            inbox: VecDeque::new(),
            close_code: None,
            close_reason: String::new(),
            error: None,
        }));

        self.conns.lock().insert(
            id,
            WsConn {
                tx: Some(tx),
                state: Arc::clone(&state),
            },
        );

        let url_str = parsed.to_string();
        let policy_clone = policy.clone();
        let state_bg = Arc::clone(&state);

        handle.spawn(async move {
            if let Err(e) = resolve_and_validate(&host, port, &policy_clone).await {
                let mut st = state_bg.lock();
                st.error = Some(e.to_string());
                st.ready_state = 3;
                st.close_code = Some(1006);
                return;
            }
            let conn_res = tokio_tungstenite::connect_async(&url_str).await;
            let (ws, _) = match conn_res {
                Ok(pair) => pair,
                Err(e) => {
                    let mut st = state_bg.lock();
                    st.error = Some(format!("websocket connect failed: {e}"));
                    st.ready_state = 3;
                    st.close_code = Some(1006);
                    return;
                }
            };
            {
                let mut st = state_bg.lock();
                if st.ready_state == 2 {
                    st.ready_state = 3;
                    st.close_code = Some(1000);
                    return;
                }
                st.ready_state = 1;
            }

            let (mut sink, mut stream) = ws.split();
            let writer = tokio::spawn(async move {
                while let Some(msg) = rx.recv().await {
                    let is_close = matches!(msg, Message::Close(_));
                    if sink.send(msg).await.is_err() || is_close {
                        break;
                    }
                }
            });

            while let Some(item) = stream.next().await {
                match item {
                    Ok(Message::Text(txt)) => {
                        let mut st = state_bg.lock();
                        if st.inbox.len() < MAX_WS_INBOX {
                            st.inbox.push_back(WsIncoming {
                                is_binary: false,
                                data: txt,
                            });
                        }
                    }
                    Ok(Message::Binary(bin)) => {
                        let mut st = state_bg.lock();
                        if st.inbox.len() < MAX_WS_INBOX {
                            st.inbox.push_back(WsIncoming {
                                is_binary: true,
                                data: base64::engine::general_purpose::STANDARD.encode(bin),
                            });
                        }
                    }
                    Ok(Message::Close(frame)) => {
                        let mut st = state_bg.lock();
                        st.close_code = frame.as_ref().map(|f| f.code.into()).or(Some(1000));
                        st.close_reason = frame
                            .map(|f| f.reason.to_string())
                            .unwrap_or_default();
                        break;
                    }
                    Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => {}
                    Err(e) => {
                        let mut st = state_bg.lock();
                        st.error = Some(e.to_string());
                        st.close_code = Some(1006);
                        break;
                    }
                }
            }
            writer.abort();
            let mut st = state_bg.lock();
            st.ready_state = 3;
            if st.close_code.is_none() {
                st.close_code = Some(1000);
            }
        });

        Ok(id)
    }

    pub fn send(&self, conn_id: u64, data: &str, is_binary: bool) -> std::result::Result<(), String> {
        let tx = {
            let conns = self.conns.lock();
            let conn = conns
                .get(&conn_id)
                .ok_or_else(|| "websocket not found".to_string())?;
            let ready = conn.state.lock().ready_state;
            if ready != 1 {
                return Err(format!("websocket is not OPEN (state={ready})"));
            }
            conn.tx
                .clone()
                .ok_or_else(|| "websocket already closed".to_string())?
        };
        let msg = if is_binary {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|e| format!("invalid base64 ws frame: {e}"))?;
            Message::Binary(bytes)
        } else {
            Message::Text(data.to_string())
        };
        tx.try_send(msg).map_err(|e| format!("ws send failed: {e}"))
    }

    pub fn poll(&self, conn_id: u64) -> WsPollState {
        let state_arc = {
            let conns = self.conns.lock();
            conns.get(&conn_id).map(|c| Arc::clone(&c.state))
        };
        let Some(state_arc) = state_arc else {
            return WsPollState {
                ready_state: 3,
                messages: Vec::new(),
                close_code: Some(1006),
                close_reason: "closed".into(),
                error: None,
            };
        };
        let mut st = state_arc.lock();
        let messages: Vec<WsIncoming> = st.inbox.drain(..).collect();
        let out = WsPollState {
            ready_state: st.ready_state,
            messages,
            close_code: st.close_code,
            close_reason: st.close_reason.clone(),
            error: st.error.clone(),
        };
        drop(st);
        if out.ready_state == 3 && out.messages.is_empty() {
            self.conns.lock().remove(&conn_id);
        }
        out
    }

    pub fn active_count(&self) -> usize {
        self.conns.lock().len()
    }

    pub fn close(&self, conn_id: u64) {
        if let Some(mut conn) = self.conns.lock().remove(&conn_id) {
            if let Some(tx) = conn.tx.take() {
                let _ = tx.try_send(Message::Close(None));
            }
            let mut st = conn.state.lock();
            if st.ready_state < 2 {
                st.ready_state = 2;
            }
        }
    }
}
