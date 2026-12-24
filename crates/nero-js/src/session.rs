use crate::dom_ops::{ConsoleEntry, HostBridge, JsDialog, JsNetHandler};
use crate::runtime::{
    drain_jobs, format_caught_error, format_value, install_bridge, run_scripts_in_ctx,
    HttpModuleLoader, HttpModuleResolver, JsOptions, ScriptEntry,
};
use crate::value::CdpRemoteObject;
use nero_core::BrowserProfile;
use nero_dom::{Document, NodeId};
use nero_style::Stylesheet;
use parking_lot::Mutex;
use rquickjs::{CatchResultExt, Context, Runtime, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Incremental tab state delta emitted after every command against a `LiveJsSession`.
pub struct JsSessionDelta {
    pub doc: Option<Document>,
    pub url: String,
    pub local_storage: Option<HashMap<String, String>>,
    pub session_storage: Option<HashMap<String, String>>,
    pub set_cookies: Vec<String>,
    pub console: Vec<ConsoleEntry>,
    pub dialogs: Vec<JsDialog>,
    pub navigated_to: Option<String>,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub history_urls: Vec<String>,
    pub history_index: usize,
    pub bindings: Vec<(String, String)>,
    pub idb_data: Option<HashMap<String, serde_json::Value>>,
    pub cache_data: Option<HashMap<String, serde_json::Value>>,
}

pub struct LiveJsInit {
    pub doc: Document,
    pub url: String,
    pub profile: BrowserProfile,
    pub local_storage: HashMap<String, String>,
    pub session_storage: HashMap<String, String>,
    pub idb_store: HashMap<String, serde_json::Value>,
    pub cache_store: HashMap<String, serde_json::Value>,
    pub frames: Vec<serde_json::Value>,
    pub cookies_header: String,
    pub external_sheets: Vec<Arc<Stylesheet>>,
    pub net_handler: Option<Arc<dyn JsNetHandler>>,
    pub options: JsOptions,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub history_urls: Vec<String>,
    pub history_index: usize,
}

enum JsCmd {
    RunScripts {
        init_scripts: Vec<String>,
        scripts: Vec<ScriptEntry>,
        fire_lifecycle: bool,
        cookies_header: Option<String>,
        net_handler: Option<Arc<dyn JsNetHandler>>,
        reply: Sender<(Vec<String>, JsSessionDelta)>,
    },
    Eval {
        expression: String,
        await_promise: bool,
        timeout_ms: u64,
        cookies_header: Option<String>,
        net_handler: Option<Arc<dyn JsNetHandler>>,
        reply: Sender<(CdpRemoteObject, Option<String>, JsSessionDelta)>,
    },
    DispatchEvent {
        node_id: NodeId,
        event_type: String,
        init_json: String,
        cookies_header: Option<String>,
        net_handler: Option<Arc<dyn JsNetHandler>>,
        reply: Sender<(bool, Option<String>, JsSessionDelta)>,
    },
    AddBinding {
        name: String,
        reply: Sender<()>,
    },
    UpdateProfile {
        profile: BrowserProfile,
        reply: Sender<()>,
    },
    Shutdown {
        reply: Sender<()>,
    },
}

/// Persistent single-threaded QuickJS-NG actor for an active Hot browser tab.
/// Keeps closures, `window` state, ES modules, timers, `MutationObserver`s, and event listeners
/// alive across `navigate` -> `click` -> `type` -> `eval` until the tab is demoted/frozen.
pub struct LiveJsSession {
    tx: Sender<JsCmd>,
    handle: Option<JoinHandle<()>>,
}

impl LiveJsSession {
    pub fn spawn(init: LiveJsInit) -> std::result::Result<Self, String> {
        let (tx, rx) = mpsc::channel::<JsCmd>();
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<(), String>>();

        let handle = std::thread::Builder::new()
            .name("nero-qjs-tab".into())
            .spawn(move || {
                let opts = init.options.clone();
                let deadline = Arc::new(Mutex::new(
                    Instant::now() + Duration::from_millis(opts.timeout_ms.max(50)),
                ));
                let interrupted = Arc::new(Mutex::new(false));
                let (dl_c, intr_c) = (Arc::clone(&deadline), Arc::clone(&interrupted));

                let Ok(rt) = Runtime::new() else {
                    let _ = ready_tx.send(Err("failed to initialize QuickJS runtime".into()));
                    return;
                };
                rt.set_memory_limit(opts.memory_limit_bytes.max(4 * 1024 * 1024));
                rt.set_max_stack_size(opts.max_stack_bytes.max(128 * 1024));
                rt.set_interrupt_handler(Some(Box::new(move || {
                    if Instant::now() >= *dl_c.lock() {
                        *intr_c.lock() = true;
                        true
                    } else {
                        false
                    }
                })));

                let Ok(ctx) = Context::full(&rt) else {
                    let _ = ready_tx.send(Err("failed to create QuickJS context".into()));
                    return;
                };

                let bridge = Rc::new(RefCell::new(HostBridge {
                    doc: init.doc,
                    url: init.url.clone(),
                    profile: init.profile,
                    local_storage: init.local_storage,
                    session_storage: init.session_storage,
                    cookies_header: init.cookies_header,
                    set_cookies: Vec::new(),
                    console: Vec::new(),
                    navigated_to: None,
                    dialogs: Vec::new(),
                    dialog_accept: opts.dialog_accept,
                    dialog_prompt_reply: opts.dialog_prompt_reply.clone(),
                    external_sheets: init.external_sheets,
                    net_handler: init.net_handler,
                    fetch_count: 0,
                    max_fetches: opts.max_fetches,
                    mutations: Vec::new(),
                    started_at: Instant::now(),
                    scroll_x: init.scroll_x,
                    scroll_y: init.scroll_y,
                    history_urls: init.history_urls,
                    history_index: init.history_index,
                    doc_version: 1,
                    doc_dirty: false,
                    storage_dirty: false,
                    cached_layout_version: 0,
                    cached_styles: None,
                    cached_layout: None,
                    binding_events: Vec::new(),
                    idb_store: init.idb_store,
                    idb_dirty: false,
                    cache_store: init.cache_store,
                    cache_dirty: false,
                    frames: init.frames,
                }));
                let base_url = Arc::new(Mutex::new(init.url));
                rt.set_loader(
                    HttpModuleResolver {
                        fallback_base: Arc::clone(&base_url),
                    },
                    HttpModuleLoader {
                        bridge: Rc::clone(&bridge),
                        cache: HashMap::new(),
                    },
                );

                let init_ok = ctx.with(|ctx| install_bridge(&ctx, &bridge));
                if let Err(e) = init_ok {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
                let _ = ready_tx.send(Ok(()));

                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        JsCmd::RunScripts {
                            init_scripts,
                            scripts,
                            fire_lifecycle,
                            cookies_header,
                            net_handler,
                            reply,
                        } => {
                            {
                                let mut b = bridge.borrow_mut();
                                if let Some(ch) = cookies_header {
                                    b.cookies_header = ch;
                                }
                                if net_handler.is_some() {
                                    b.net_handler = net_handler;
                                }
                                b.fetch_count = 0;
                                b.doc_dirty = false;
                                b.storage_dirty = false;
                            }
                            *interrupted.lock() = false;
                            *deadline.lock() =
                                Instant::now() + Duration::from_millis(opts.timeout_ms.max(50));
                            let mut exceptions = Vec::new();
                            ctx.with(|ctx| {
                                run_scripts_in_ctx(
                                    &ctx,
                                    &base_url,
                                    &init_scripts,
                                    &scripts,
                                    fire_lifecycle,
                                    &opts,
                                    &interrupted,
                                    &mut exceptions,
                                );
                            });
                            let delta = take_delta(&bridge);
                            let _ = reply.send((exceptions, delta));
                        }
                        JsCmd::Eval {
                            expression,
                            await_promise,
                            timeout_ms,
                            cookies_header,
                            net_handler,
                            reply,
                        } => {
                            {
                                let mut b = bridge.borrow_mut();
                                if let Some(ch) = cookies_header {
                                    b.cookies_header = ch;
                                }
                                if net_handler.is_some() {
                                    b.net_handler = net_handler;
                                }
                                b.fetch_count = 0;
                                b.doc_dirty = false;
                                b.storage_dirty = false;
                            }
                            *interrupted.lock() = false;
                            *deadline.lock() =
                                Instant::now() + Duration::from_millis(timeout_ms.max(50));
                            let (obj, exc) = ctx.with(|ctx| {
                                match ctx.eval::<Value<'_>, _>(expression.as_str()).catch(&ctx) {
                                    Ok(mut val) => {
                                        drain_jobs(&ctx, opts.max_timer_steps);
                                        if await_promise && val.is_promise() {
                                            if let Some(p) = val.as_promise() {
                                                match p.clone().finish::<Value<'_>>().catch(&ctx) {
                                                    Ok(resolved) => val = resolved,
                                                    Err(e) => {
                                                        return (
                                                            CdpRemoteObject::undefined(),
                                                            Some(format_caught_error(
                                                                e,
                                                                *interrupted.lock(),
                                                            )),
                                                        );
                                                    }
                                                }
                                            }
                                            drain_jobs(&ctx, opts.max_timer_steps);
                                        }
                                        (format_value(&ctx, val), None)
                                    }
                                    Err(err) => (
                                        CdpRemoteObject::undefined(),
                                        Some(format_caught_error(err, *interrupted.lock())),
                                    ),
                                }
                            });
                            let delta = take_delta(&bridge);
                            let _ = reply.send((obj, exc, delta));
                        }
                        JsCmd::DispatchEvent {
                            node_id,
                            event_type,
                            init_json,
                            cookies_header,
                            net_handler,
                            reply,
                        } => {
                            {
                                let mut b = bridge.borrow_mut();
                                if let Some(ch) = cookies_header {
                                    b.cookies_header = ch;
                                }
                                if net_handler.is_some() {
                                    b.net_handler = net_handler;
                                }
                                b.fetch_count = 0;
                                b.doc_dirty = false;
                                b.storage_dirty = false;
                            }
                            *interrupted.lock() = false;
                            *deadline.lock() =
                                Instant::now() + Duration::from_millis(opts.timeout_ms.max(50));
                            let code = format!(
                                "globalThis.__neroDispatchDomEvent({}, {}, {});",
                                node_id.0,
                                serde_json::to_string(&event_type).unwrap_or_else(|_| "\"click\"".into()),
                                init_json
                            );
                            let (allowed, exc) = ctx.with(|ctx| {
                                match ctx.eval::<bool, _>(code.as_str()).catch(&ctx) {
                                    Ok(ok) => {
                                        drain_jobs(&ctx, opts.max_timer_steps);
                                        (ok, None)
                                    }
                                    Err(e) => (
                                        true,
                                        Some(format_caught_error(e, *interrupted.lock())),
                                    ),
                                }
                            });
                            let delta = take_delta(&bridge);
                            let _ = reply.send((allowed, exc, delta));
                        }
                        JsCmd::AddBinding { name, reply } => {
                            let code = format!(
                                "globalThis.__neroRegisterBinding({});",
                                serde_json::to_string(&name).unwrap_or_else(|_| "\"\"".into())
                            );
                            ctx.with(|ctx| {
                                let _ = ctx.eval::<(), _>(code.as_str()).catch(&ctx);
                            });
                            let _ = reply.send(());
                        }
                        JsCmd::UpdateProfile { profile, reply } => {
                            let mut b = bridge.borrow_mut();
                            b.profile = profile;
                            b.cached_layout_version = 0;
                            let _ = reply.send(());
                        }
                        JsCmd::Shutdown { reply } => {
                            let _ = reply.send(());
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("spawn js thread error: {e}"))?;

        ready_rx
            .recv()
            .map_err(|_| "js thread died during init".to_string())??;
        Ok(Self {
            tx,
            handle: Some(handle),
        })
    }

    pub fn run_scripts(
        &self,
        init_scripts: Vec<String>,
        scripts: Vec<ScriptEntry>,
        fire_lifecycle: bool,
        cookies_header: Option<String>,
        net_handler: Option<Arc<dyn JsNetHandler>>,
    ) -> std::result::Result<(Vec<String>, JsSessionDelta), String> {
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(JsCmd::RunScripts {
                init_scripts,
                scripts,
                fire_lifecycle,
                cookies_header,
                net_handler,
                reply: rtx,
            })
            .map_err(|_| "js session closed".to_string())?;
        rrx.recv().map_err(|_| "js session died".to_string())
    }

    pub fn evaluate(
        &self,
        expression: String,
        await_promise: bool,
        timeout_ms: u64,
        cookies_header: Option<String>,
        net_handler: Option<Arc<dyn JsNetHandler>>,
    ) -> std::result::Result<(CdpRemoteObject, Option<String>, JsSessionDelta), String> {
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(JsCmd::Eval {
                expression,
                await_promise,
                timeout_ms,
                cookies_header,
                net_handler,
                reply: rtx,
            })
            .map_err(|_| "js session closed".to_string())?;
        rrx.recv().map_err(|_| "js session died".to_string())
    }

    pub fn dispatch_event(
        &self,
        node_id: NodeId,
        event_type: &str,
        init_json: &str,
        cookies_header: Option<String>,
        net_handler: Option<Arc<dyn JsNetHandler>>,
    ) -> std::result::Result<(bool, Option<String>, JsSessionDelta), String> {
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(JsCmd::DispatchEvent {
                node_id,
                event_type: event_type.to_string(),
                init_json: init_json.to_string(),
                cookies_header,
                net_handler,
                reply: rtx,
            })
            .map_err(|_| "js session closed".to_string())?;
        rrx.recv().map_err(|_| "js session died".to_string())
    }

    pub fn add_binding(&self, name: &str) {
        let (rtx, rrx) = mpsc::channel();
        if self
            .tx
            .send(JsCmd::AddBinding {
                name: name.to_string(),
                reply: rtx,
            })
            .is_ok()
        {
            let _ = rrx.recv();
        }
    }

    pub fn update_profile(&self, profile: BrowserProfile) {
        let (rtx, rrx) = mpsc::channel();
        if self.tx.send(JsCmd::UpdateProfile { profile, reply: rtx }).is_ok() {
            let _ = rrx.recv();
        }
    }
}

impl Drop for LiveJsSession {
    fn drop(&mut self) {
        let (rtx, rrx) = mpsc::channel();
        if self.tx.send(JsCmd::Shutdown { reply: rtx }).is_ok() {
            let _ = rrx.recv_timeout(Duration::from_millis(500));
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn take_delta(bridge: &Rc<RefCell<HostBridge>>) -> JsSessionDelta {
    let mut b = bridge.borrow_mut();
    let doc = if b.doc_dirty {
        b.doc_dirty = false;
        Some(b.doc.clone())
    } else {
        None
    };
    let (local_storage, session_storage) = if b.storage_dirty {
        b.storage_dirty = false;
        (Some(b.local_storage.clone()), Some(b.session_storage.clone()))
    } else {
        (None, None)
    };
    let idb_data = if b.idb_dirty {
        b.idb_dirty = false;
        Some(b.idb_store.clone())
    } else {
        None
    };
    let cache_data = if b.cache_dirty {
        b.cache_dirty = false;
        Some(b.cache_store.clone())
    } else {
        None
    };
    JsSessionDelta {
        doc,
        url: b.url.clone(),
        local_storage,
        session_storage,
        set_cookies: std::mem::take(&mut b.set_cookies),
        console: std::mem::take(&mut b.console),
        dialogs: std::mem::take(&mut b.dialogs),
        navigated_to: b.navigated_to.take(),
        scroll_x: b.scroll_x,
        scroll_y: b.scroll_y,
        history_urls: b.history_urls.clone(),
        history_index: b.history_index,
        bindings: std::mem::take(&mut b.binding_events),
        idb_data,
        cache_data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nero_dom::parse_html;

    #[test]
    fn live_session_persists_state_listeners_and_prevent_default() {
        let doc = parse_html(
            r#"<html><body>
              <a id="lnk" href="/leave">Click</a>
              <span id="cnt">0</span>
            </body></html>"#,
        );
        let lnk_id = doc.get_element_by_id("lnk").unwrap();
        let session = LiveJsSession::spawn(LiveJsInit {
            doc,
            url: "https://spa.test/".into(),
            profile: BrowserProfile::default(),
            local_storage: HashMap::new(),
            session_storage: HashMap::new(),
            idb_store: HashMap::new(),
            cache_store: HashMap::new(),
            frames: Vec::new(),
            cookies_header: String::new(),
            external_sheets: Vec::new(),
            net_handler: None,
            options: JsOptions::default(),
            scroll_x: 0.0,
            scroll_y: 0.0,
            history_urls: vec!["https://spa.test/".into()],
            history_index: 0,
        })
        .unwrap();

        let (exc, d1) = session
            .run_scripts(
                vec![],
                vec![ScriptEntry::classic(
                    r#"
                    window.n = 0;
                    const lnk = document.getElementById('lnk');
                    lnk.addEventListener('click', (e) => {
                      e.preventDefault();
                      window.n += 1;
                      document.getElementById('cnt').textContent = String(window.n);
                    });
                    "#,
                    "inline#0",
                )],
                true,
                None,
                None,
            )
            .unwrap();
        assert!(exc.is_empty(), "exc: {exc:?}");
        assert!(d1.doc.is_none(), "non-mutating script should not clone doc");

        // Dispatch click #1 -> preventDefault() must return allowed=false and increment counter
        let (allowed1, exc1, d2) = session.dispatch_event(lnk_id, "click", "{}", None, None).unwrap();
        assert!(exc1.is_none(), "exc1: {exc1:?}");
        assert!(!allowed1, "preventDefault should make dispatch_event return false");
        let doc2 = d2.doc.unwrap();
        assert_eq!(doc2.inner_text(doc2.get_element_by_id("cnt").unwrap()), "1");

        // Dispatch click #2 -> closure state persists!
        let (allowed2, _, d3) = session.dispatch_event(lnk_id, "click", "{}", None, None).unwrap();
        assert!(!allowed2);
        let doc3 = d3.doc.unwrap();
        assert_eq!(doc3.inner_text(doc3.get_element_by_id("cnt").unwrap()), "2");

        // Subsequent eval still sees `window.n === 2`
        let (val, exc3, _) = session.evaluate("window.n * 10".into(), true, 2000, None, None).unwrap();
        assert!(exc3.is_none());
        assert_eq!(val.value.unwrap(), serde_json::json!(20));
    }
}
