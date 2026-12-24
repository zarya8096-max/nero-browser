use crate::dom_ops::HostBridge;
pub use crate::dom_ops::{ConsoleEntry, JsDialog, JsNetHandler, JsNetRequest, JsNetResponse};
use crate::value::CdpRemoteObject;
use base64::Engine;
use nero_core::BrowserProfile;
use nero_dom::Document;
use nero_style::Stylesheet;
use parking_lot::Mutex;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Function, Module, Runtime, Value};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

const BOOTSTRAP_JS: &str = include_str!("bootstrap.js");

#[derive(Debug, Clone)]
pub struct JsOptions {
    pub memory_limit_bytes: usize,
    pub max_stack_bytes: usize,
    pub timeout_ms: u64,
    pub max_fetches: usize,
    pub max_timer_steps: usize,
    pub await_promise: bool,
    pub dialog_accept: bool,
    pub dialog_prompt_reply: Option<String>,
}

impl Default for JsOptions {
    fn default() -> Self {
        Self {
            memory_limit_bytes: 128 * 1024 * 1024,
            max_stack_bytes: 1024 * 1024,
            timeout_ms: 10_000,
            max_fetches: 96,
            max_timer_steps: 64,
            await_promise: true,
            dialog_accept: true,
            dialog_prompt_reply: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalResult {
    pub result: CdpRemoteObject,
    pub console: Vec<ConsoleEntry>,
    pub exception: Option<String>,
    pub steps_executed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navigated_to: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dialogs: Vec<JsDialog>,
}

#[derive(Debug, Clone)]
pub struct ScriptEntry {
    pub source: String,
    pub origin: String,
    pub is_module: bool,
}

impl ScriptEntry {
    pub fn classic(source: impl Into<String>, origin: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            origin: origin.into(),
            is_module: false,
        }
    }

    pub fn module(source: impl Into<String>, origin: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            origin: origin.into(),
            is_module: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScriptRunReport {
    pub console: Vec<ConsoleEntry>,
    pub exceptions: Vec<String>,
    pub dialogs: Vec<JsDialog>,
    pub navigated_to: Option<String>,
    pub fetches: usize,
    pub bindings: Vec<(String, String)>,
}

/// Mutable browser-tab state bridged into the QuickJS-NG runtime during script execution.
pub struct JsHostState<'a> {
    pub doc: &'a mut Document,
    pub url: &'a mut String,
    pub profile: &'a BrowserProfile,
    pub local_storage: &'a mut HashMap<String, String>,
    pub session_storage: &'a mut HashMap<String, String>,
    pub cookies_header: String,
    pub set_cookies: Vec<String>,
    pub console: Vec<ConsoleEntry>,
    pub navigated_to: Option<String>,
    pub dialogs: Vec<JsDialog>,
    pub external_sheets: Vec<Arc<Stylesheet>>,
    pub net_handler: Option<Arc<dyn JsNetHandler>>,
    pub options: JsOptions,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub history_urls: Vec<String>,
    pub history_index: usize,
}

impl<'a> JsHostState<'a> {
    pub fn simple(
        doc: &'a mut Document,
        url: &'a mut String,
        profile: &'a BrowserProfile,
        local_storage: &'a mut HashMap<String, String>,
        session_storage: &'a mut HashMap<String, String>,
    ) -> Self {
        Self {
            doc,
            url,
            profile,
            local_storage,
            session_storage,
            cookies_header: String::new(),
            set_cookies: Vec::new(),
            console: Vec::new(),
            navigated_to: None,
            dialogs: Vec::new(),
            external_sheets: Vec::new(),
            net_handler: None,
            options: JsOptions::default(),
            scroll_x: 0.0,
            scroll_y: 0.0,
            history_urls: Vec::new(),
            history_index: 0,
        }
    }
}

/// ES module specifier resolver supporting HTTP(S), relative paths, and `data:` URLs.
pub(crate) struct HttpModuleResolver {
    pub fallback_base: Arc<Mutex<String>>,
}

impl Resolver for HttpModuleResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if name.starts_with("http://") || name.starts_with("https://") || name.starts_with("data:") {
            return Ok(name.to_string());
        }
        let base_str = if base.starts_with("http://") || base.starts_with("https://") {
            base.to_string()
        } else {
            self.fallback_base.lock().clone()
        };
        if let Ok(base_url) = Url::parse(&base_str) {
            if let Ok(joined) = base_url.join(name) {
                if matches!(joined.scheme(), "http" | "https") {
                    return Ok(joined.to_string());
                }
            }
        }
        Err(rquickjs::Error::new_resolving(base, name))
    }
}

/// ES module loader fetching modules through the live `JsNetHandler` (with JSON attribute support).
pub(crate) struct HttpModuleLoader {
    pub bridge: Rc<RefCell<HostBridge>>,
    pub cache: HashMap<String, String>,
}

impl Loader for HttpModuleLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, rquickjs::module::Declared>> {
        let is_json = attributes
            .and_then(|a| a.get_type().ok().flatten())
            .map(|t| t.eq_ignore_ascii_case("json"))
            .unwrap_or(false);

        let raw_source = if let Some(cached) = self.cache.get(name) {
            cached.clone()
        } else if let Some(rest) = name.strip_prefix("data:") {
            let src = decode_data_module(rest)
                .ok_or_else(|| rquickjs::Error::new_loading_message(name, "invalid data: module"))?;
            self.cache.insert(name.to_string(), src.clone());
            src
        } else {
            let (handler, allowed) = {
                let mut b = self.bridge.borrow_mut();
                if b.fetch_count >= b.max_fetches {
                    (None, false)
                } else {
                    b.fetch_count += 1;
                    (b.net_handler.clone(), true)
                }
            };
            if !allowed {
                return Err(rquickjs::Error::new_loading_message(name, "module fetch budget exceeded"));
            }
            let Some(h) = handler else {
                return Err(rquickjs::Error::new_loading_message(name, "no network handler for module"));
            };
            let resp = h
                .fetch(JsNetRequest {
                    url: name.to_string(),
                    method: "GET".into(),
                    headers: vec![("Accept".into(), "*/*".into())],
                    body: None,
                    is_xhr: false,
                })
                .map_err(|e| rquickjs::Error::new_loading_message(name, e))?;
            if resp.status >= 400 {
                return Err(rquickjs::Error::new_loading_message(
                    name,
                    format!("HTTP {}", resp.status),
                ));
            }
            let src = String::from_utf8_lossy(&resp.body).into_owned();
            if src.len() > 1024 * 1024 {
                return Err(rquickjs::Error::new_loading_message(name, "module exceeds 1 MiB cap"));
            }
            self.cache.insert(name.to_string(), src.clone());
            src
        };

        let source = if is_json || name.ends_with(".json") {
            format!("export default {raw_source};")
        } else {
            raw_source
        };
        Module::declare(ctx.clone(), name, source)
    }
}

fn decode_data_module(rest: &str) -> Option<String> {
    let (meta, payload) = rest.split_once(',')?;
    if meta.ends_with(";base64") {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload.trim())
            .ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        let decoded: Vec<u8> = percent_encoding::percent_decode_str(payload).collect();
        Some(String::from_utf8_lossy(&decoded).into_owned())
    }
}

/// Standards-compliant QuickJS-NG (ES2023+) pooled browser JavaScript engine with ES Modules.
pub struct JsRuntime;

impl JsRuntime {
    pub fn evaluate(host: &mut JsHostState<'_>, source: &str) -> EvalResult {
        Self::evaluate_with_init(host, &[], source)
    }

    pub fn evaluate_with_init(
        host: &mut JsHostState<'_>,
        init_scripts: &[String],
        source: &str,
    ) -> EvalResult {
        let opts = host.options.clone();
        let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_millis(opts.timeout_ms.max(50))));
        let interrupted = Arc::new(Mutex::new(false));
        let (dl_c, intr_c) = (Arc::clone(&deadline), Arc::clone(&interrupted));

        let Ok(rt) = Runtime::new() else {
            return EvalResult {
                result: CdpRemoteObject::undefined(),
                console: Vec::new(),
                exception: Some("failed to initialize QuickJS runtime".into()),
                steps_executed: 0,
                navigated_to: None,
                dialogs: Vec::new(),
            };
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
            return EvalResult {
                result: CdpRemoteObject::undefined(),
                console: Vec::new(),
                exception: Some("failed to create QuickJS context".into()),
                steps_executed: 0,
                navigated_to: None,
                dialogs: Vec::new(),
            };
        };

        let bridge = Rc::new(RefCell::new(take_bridge(host)));
        let base_url = Arc::new(Mutex::new(bridge.borrow().url.clone()));
        rt.set_loader(
            HttpModuleResolver {
                fallback_base: Arc::clone(&base_url),
            },
            HttpModuleLoader {
                bridge: Rc::clone(&bridge),
                cache: HashMap::new(),
            },
        );

        let (result, exception) = ctx.with(|ctx| {
            if let Err(e) = install_bridge(&ctx, &bridge) {
                return (CdpRemoteObject::undefined(), Some(e));
            }
            for init in init_scripts {
                let _ = ctx.eval::<(), _>(init.as_str()).catch(&ctx);
                drain_jobs(&ctx, opts.max_timer_steps);
            }
            let eval_res = ctx.eval::<Value<'_>, _>(source).catch(&ctx);
            match eval_res {
                Ok(mut val) => {
                    drain_jobs(&ctx, opts.max_timer_steps);
                    if opts.await_promise && val.is_promise() {
                        if let Some(p) = val.as_promise() {
                            if let Ok(resolved) = p.clone().finish::<Value<'_>>().catch(&ctx) {
                                val = resolved;
                            } else {
                                return (
                                    CdpRemoteObject::undefined(),
                                    Some("Promise rejected".into()),
                                );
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

        restore_bridge(host, bridge);

        EvalResult {
            result,
            console: host.console.clone(),
            exception,
            steps_executed: 1,
            navigated_to: host.navigated_to.clone(),
            dialogs: host.dialogs.clone(),
        }
    }

    pub fn run_scripts(
        host: &mut JsHostState<'_>,
        init_scripts: &[String],
        scripts: &[ScriptEntry],
        fire_lifecycle: bool,
    ) -> ScriptRunReport {
        let opts = host.options.clone();
        let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_millis(opts.timeout_ms.max(50))));
        let interrupted = Arc::new(Mutex::new(false));
        let (dl_c, intr_c) = (Arc::clone(&deadline), Arc::clone(&interrupted));

        let Ok(rt) = Runtime::new() else {
            return ScriptRunReport {
                exceptions: vec!["failed to initialize QuickJS runtime".into()],
                ..Default::default()
            };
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
            return ScriptRunReport {
                exceptions: vec!["failed to create QuickJS context".into()],
                ..Default::default()
            };
        };

        let bridge = Rc::new(RefCell::new(take_bridge(host)));
        let base_url = Arc::new(Mutex::new(bridge.borrow().url.clone()));
        rt.set_loader(
            HttpModuleResolver {
                fallback_base: Arc::clone(&base_url),
            },
            HttpModuleLoader {
                bridge: Rc::clone(&bridge),
                cache: HashMap::new(),
            },
        );

        let mut exceptions = Vec::new();
        ctx.with(|ctx| {
            if let Err(e) = install_bridge(&ctx, &bridge) {
                exceptions.push(e);
                return;
            }
            run_scripts_in_ctx(&ctx, &base_url, init_scripts, scripts, fire_lifecycle, &opts, &interrupted, &mut exceptions);
        });

        let fetches = bridge.borrow().fetch_count;
        let bindings = std::mem::take(&mut bridge.borrow_mut().binding_events);
        restore_bridge(host, bridge);

        ScriptRunReport {
            console: host.console.clone(),
            exceptions,
            dialogs: host.dialogs.clone(),
            navigated_to: host.navigated_to.clone(),
            fetches,
            bindings,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_scripts_in_ctx<'js>(
    ctx: &Ctx<'js>,
    base_url: &Arc<Mutex<String>>,
    init_scripts: &[String],
    scripts: &[ScriptEntry],
    fire_lifecycle: bool,
    opts: &JsOptions,
    interrupted: &Arc<Mutex<bool>>,
    exceptions: &mut Vec<String>,
) {
    for init in init_scripts {
        if let Err(e) = ctx.eval::<(), _>(init.as_str()).catch(ctx) {
            exceptions.push(format_caught_error(e, *interrupted.lock()));
        }
        if *interrupted.lock() {
            return;
        }
        drain_jobs(ctx, opts.max_timer_steps);
    }
    for script in scripts {
        if script.source.trim().is_empty() {
            continue;
        }
        let res = if script.is_module {
            let mod_name = if script.origin.starts_with("http://") || script.origin.starts_with("https://") {
                *base_url.lock() = script.origin.clone();
                script.origin.clone()
            } else {
                format!("{}#{}", *base_url.lock(), script.origin)
            };
            match Module::evaluate(ctx.clone(), mod_name, script.source.as_str()).catch(ctx) {
                Ok(promise) => promise.finish::<()>().catch(ctx),
                Err(e) => Err(e),
            }
        } else {
            ctx.eval::<(), _>(script.source.as_str()).catch(ctx)
        };
        if let Err(e) = res {
            exceptions.push(format!(
                "{}: {}",
                script.origin,
                format_caught_error(e, *interrupted.lock())
            ));
            if *interrupted.lock() {
                return;
            }
        }
        drain_jobs(ctx, opts.max_timer_steps / 4 + 2);
    }
    if fire_lifecycle && !*interrupted.lock() {
        let _ = ctx
            .eval::<(), _>("globalThis.__neroDispatchLifecycle('DOMContentLoaded');")
            .catch(ctx);
        drain_jobs(ctx, opts.max_timer_steps);
        let _ = ctx
            .eval::<(), _>("globalThis.__neroDispatchLifecycle('load');")
            .catch(ctx);
        drain_jobs(ctx, opts.max_timer_steps);
    }
}

pub(crate) fn take_bridge(host: &mut JsHostState<'_>) -> HostBridge {
    HostBridge {
        doc: std::mem::take(host.doc),
        url: host.url.clone(),
        profile: host.profile.clone(),
        local_storage: std::mem::take(host.local_storage),
        session_storage: std::mem::take(host.session_storage),
        cookies_header: host.cookies_header.clone(),
        set_cookies: std::mem::take(&mut host.set_cookies),
        console: std::mem::take(&mut host.console),
        navigated_to: host.navigated_to.take(),
        dialogs: std::mem::take(&mut host.dialogs),
        dialog_accept: host.options.dialog_accept,
        dialog_prompt_reply: host.options.dialog_prompt_reply.clone(),
        external_sheets: host.external_sheets.clone(),
        net_handler: host.net_handler.clone(),
        fetch_count: 0,
        max_fetches: host.options.max_fetches,
        mutations: Vec::new(),
        started_at: Instant::now(),
        scroll_x: host.scroll_x,
        scroll_y: host.scroll_y,
        history_urls: host.history_urls.clone(),
        history_index: host.history_index,
        doc_version: 1,
        doc_dirty: false,
        storage_dirty: false,
        cached_layout_version: 0,
        cached_styles: None,
        cached_layout: None,
        binding_events: Vec::new(),
        idb_store: HashMap::new(),
        idb_dirty: false,
        cache_store: HashMap::new(),
        cache_dirty: false,
        frames: Vec::new(),
    }
}

fn restore_bridge(host: &mut JsHostState<'_>, bridge: Rc<RefCell<HostBridge>>) {
    let mut b = bridge.borrow_mut();
    *host.doc = std::mem::take(&mut b.doc);
    *host.url = std::mem::take(&mut b.url);
    *host.local_storage = std::mem::take(&mut b.local_storage);
    *host.session_storage = std::mem::take(&mut b.session_storage);
    host.cookies_header = std::mem::take(&mut b.cookies_header);
    host.set_cookies = std::mem::take(&mut b.set_cookies);
    host.console = std::mem::take(&mut b.console);
    host.navigated_to = b.navigated_to.take();
    host.dialogs = std::mem::take(&mut b.dialogs);
    host.scroll_x = b.scroll_x;
    host.scroll_y = b.scroll_y;
    host.history_urls = std::mem::take(&mut b.history_urls);
    host.history_index = b.history_index;
}

pub(crate) fn install_bridge<'js>(
    ctx: &rquickjs::Ctx<'js>,
    bridge: &Rc<RefCell<HostBridge>>,
) -> std::result::Result<(), String> {
    let b = Rc::clone(bridge);
    let func = Function::new(ctx.clone(), move |op: String, args_json: String| -> String {
        b.borrow_mut().dispatch(&op, &args_json)
    })
    .map_err(|e| format!("bridge bind error: {e}"))?;
    ctx.globals()
        .set("__neroCall", func)
        .map_err(|e| format!("bridge set error: {e}"))?;
    ctx.eval::<(), _>(BOOTSTRAP_JS)
        .catch(ctx)
        .map_err(|e| format!("bootstrap js error: {}", format_caught_error(e, false)))?;
    Ok(())
}

pub(crate) fn drain_jobs<'js>(ctx: &rquickjs::Ctx<'js>, max_timers: usize) {
    for _ in 0..8 {
        let _ = ctx.drain_jobs();
        let _ = ctx.eval::<(), _>("globalThis.__neroFlushMutations();");
    }
    let _ = ctx.eval::<(), _>(format!("globalThis.__neroDrainTimers({max_timers});"));
    for _ in 0..8 {
        let _ = ctx.drain_jobs();
        let _ = ctx.eval::<(), _>("globalThis.__neroFlushMutations();");
    }
}

pub(crate) fn format_value<'js>(ctx: &rquickjs::Ctx<'js>, val: Value<'js>) -> CdpRemoteObject {
    let Ok(fmt) = ctx
        .globals()
        .get::<_, Function<'js>>("__neroFormatResult")
    else {
        return CdpRemoteObject::undefined();
    };
    let Ok(json_str) = fmt.call::<_, String>((val,)) else {
        return CdpRemoteObject::undefined();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&json_str) else {
        return CdpRemoteObject::undefined();
    };
    CdpRemoteObject {
        obj_type: v
            .get("type")
            .and_then(|x| x.as_str())
            .unwrap_or("undefined")
            .into(),
        subtype: v.get("subtype").and_then(|x| x.as_str()).map(|s| s.into()),
        value: v.get("value").cloned(),
        description: v
            .get("description")
            .and_then(|x| x.as_str())
            .map(|s| s.into()),
    }
}

pub(crate) fn format_caught_error(err: CaughtError<'_>, was_interrupted: bool) -> String {
    if was_interrupted {
        return "execution step budget exceeded (timeout interrupt)".into();
    }
    match err {
        CaughtError::Exception(ex) => {
            let msg = ex.message().unwrap_or_else(|| format!("{ex:?}"));
            if msg.to_ascii_lowercase().contains("interrupted") {
                "execution step budget exceeded (timeout interrupt)".into()
            } else if let Some(stack) = ex.stack() {
                if stack.is_empty() {
                    msg
                } else {
                    format!("{msg}\n{stack}")
                }
            } else {
                msg
            }
        }
        CaughtError::Value(v) => format!("{v:?}"),
        CaughtError::Error(e) => {
            let s = e.to_string();
            if s.to_ascii_lowercase().contains("interrupted") {
                "execution step budget exceeded (timeout interrupt)".into()
            } else {
                s
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nero_dom::parse_html;

    #[test]
    fn es2023_classes_async_regexp_proxy_mutation_observer_and_dom() {
        let mut doc = parse_html(
            "<html><head><title>Test</title></head><body><ul id='list'><li>A</li><li>B</li></ul></body></html>",
        );
        let mut url = "https://example.com/app?x=1".to_string();
        let profile = BrowserProfile::default();
        let mut ls = HashMap::new();
        let mut ss = HashMap::new();
        let mut host = JsHostState::simple(&mut doc, &mut url, &profile, &mut ls, &mut ss);

        let res = JsRuntime::evaluate(
            &mut host,
            r#"
            class Counter {
              #n = 10;
              inc(d) { this.#n += d; return this.#n; }
            }
            const c = new Counter();
            const proxied = new Proxy({ a: 1 }, { get: (t, k) => k in t ? t[k] * 10 : -1 });
            const re = /nero-(\d+)/i.exec("Hello Nero-2026!");
            const muts = [];
            const mo = new MutationObserver((recs) => { for (const r of recs) muts.push(r.type); });
            const ul = document.getElementById('list');
            mo.observe(ul, { childList: true, attributes: true, subtree: true });
            const li = document.createElement('li');
            li.textContent = 'C';
            li.style.backgroundColor = 'red';
            ul.appendChild(li);
            localStorage.setItem('agent', 'nero');
            console.log('ua', navigator.userAgent);
            const items = document.querySelectorAll('#list li').map(el => el.textContent);
            const bytes = new TextEncoder().encode("سلام");
            const decoded = new TextDecoder().decode(bytes);
            let asyncVal = 0;
            Promise.resolve(21).then(v => { asyncVal = v * 2; });
            (async () => {
              const awaited = await Promise.resolve(21) * 2;
              return JSON.stringify({
                items,
                wd: navigator.webdriver,
                agent: localStorage.getItem('agent'),
                cls: c.inc(5),
                px: proxied.a + proxied.missing,
                re: re[1],
                bg: li.style.backgroundColor,
                styleAttr: li.getAttribute('style'),
                decoded,
                bw: (0b1010 & 0b1100) << 1,
                muts,
                awaited,
                asyncVal
              });
            })();
            "#,
        );
        assert!(res.exception.is_none(), "unexpected error: {:?}", res.exception);
        let parsed: serde_json::Value =
            serde_json::from_str(res.result.value.unwrap().as_str().unwrap()).unwrap();
        assert_eq!(parsed["items"], serde_json::json!(["A", "B", "C"]));
        assert_eq!(parsed["wd"], false);
        assert_eq!(parsed["agent"], "nero");
        assert_eq!(parsed["cls"], 15);
        assert_eq!(parsed["px"], 9);
        assert_eq!(parsed["re"], "2026");
        assert_eq!(parsed["bg"], "red");
        assert_eq!(parsed["decoded"], "سلام");
        assert_eq!(parsed["bw"], 16);
        assert_eq!(parsed["awaited"], 42);
        assert_eq!(parsed["asyncVal"], 42);
        assert!(!parsed["muts"].as_array().unwrap().is_empty());
        assert_eq!(res.console.len(), 1);
    }

    #[test]
    fn hostile_infinite_loop_cannot_be_caught_by_js_try_catch() {
        let mut doc = parse_html("<html><body></body></html>");
        let mut url = "https://example.com".to_string();
        let profile = BrowserProfile::default();
        let mut ls = HashMap::new();
        let mut ss = HashMap::new();
        let mut host = JsHostState::simple(&mut doc, &mut url, &profile, &mut ls, &mut ss);
        host.options.timeout_ms = 200;

        let res = JsRuntime::evaluate(&mut host, "try { while (true) {} } catch (e) { 'escaped'; }");
        assert!(res.exception.is_some());
        assert!(res.exception.unwrap().contains("step budget"));
    }

    #[test]
    fn es_modules_webcrypto_formdata_custom_elements_and_observers() {
        struct MockModNet;
        impl JsNetHandler for MockModNet {
            fn fetch(&self, req: JsNetRequest) -> std::result::Result<JsNetResponse, String> {
                if req.url == "https://app.test/math.js" {
                    return Ok(JsNetResponse {
                        url: req.url,
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("content-type".into(), "text/javascript".into())],
                        body: b"export function add(a, b) { return a + b; }".to_vec(),
                    });
                }
                Err("not found".into())
            }
        }

        let mut doc = parse_html(
            r#"<html><body>
              <form id="f"><input name="user" value="nero"/><input type="checkbox" name="ok" checked/></form>
              <div id="out"></div>
            </body></html>"#,
        );
        let mut url = "https://app.test/index.html".to_string();
        let profile = BrowserProfile {
            viewport: nero_core::Viewport {
                prefers_dark: true,
                ..nero_core::Viewport::default()
            },
            ..BrowserProfile::default()
        };
        let mut ls = HashMap::new();
        let mut ss = HashMap::new();
        let mut host = JsHostState::simple(&mut doc, &mut url, &profile, &mut ls, &mut ss);
        host.net_handler = Some(Arc::new(MockModNet));

        let rep = JsRuntime::run_scripts(
            &mut host,
            &[],
            &[ScriptEntry::module(
                r#"
                import { add } from './math.js';
                const sum = add(19, 23);
                const fd = new FormData(document.getElementById('f'));
                const dark = matchMedia('(prefers-color-scheme: dark)').matches;
                customElements.define('nero-card', class extends HTMLElement {});
                const hasEl = !!customElements.get('nero-card');
                const digBuf = await crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc'));
                const hex = Array.from(new Uint8Array(digBuf)).map(b => b.toString(16).padStart(2, '0')).join('');
                let sawResize = false;
                const ro = new ResizeObserver((entries) => { sawResize = entries.length === 1; });
                ro.observe(document.getElementById('out'));
                await Promise.resolve();
                document.getElementById('out').textContent = JSON.stringify({
                  sum, user: fd.get('user'), ok: fd.get('ok'), dark, hasEl, sawResize,
                  sha: hex.slice(0, 12)
                });
                "#,
                "inline-module#0",
            )],
            true,
        );
        assert!(rep.exceptions.is_empty(), "module exceptions: {:?}", rep.exceptions);
        let txt = doc.inner_text(doc.get_element_by_id("out").unwrap());
        let v: serde_json::Value = serde_json::from_str(&txt).unwrap();
        assert_eq!(v["sum"], 42);
        assert_eq!(v["user"], "nero");
        assert_eq!(v["ok"], "on");
        assert_eq!(v["dark"], true);
        assert_eq!(v["hasEl"], true);
        assert_eq!(v["sawResize"], true);
        // SHA-256("abc") starts with ba7816bf8f01
        assert_eq!(v["sha"], "ba7816bf8f01");
    }

    #[test]
    fn v4_web_platform_crypto_idb_caches_structured_clone_and_observers() {
        let mut doc = parse_html(r#"<html><body><div id="a"><span>One</span><span>Two</span></div><div id="res"></div></body></html>"#);
        let mut url = "https://app.test/".to_string();
        let profile = BrowserProfile::default();
        let mut ls = HashMap::new();
        let mut ss = HashMap::new();
        let mut host = JsHostState::simple(&mut doc, &mut url, &profile, &mut ls, &mut ss);
        let rep = JsRuntime::run_scripts(
            &mut host,
            &[],
            &[ScriptEntry::module(
                r#"
                // SHA-1 + HMAC + AES-256-GCM via ring
                const sha1Buf = await crypto.subtle.digest('SHA-1', new TextEncoder().encode('abc'));
                const sha1Hex = Array.from(new Uint8Array(sha1Buf)).map(b => b.toString(16).padStart(2, '0')).join('');
                const hKey = await crypto.subtle.importKey('raw', new TextEncoder().encode('secret'), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign', 'verify']);
                const sig = await crypto.subtle.sign('HMAC', hKey, new TextEncoder().encode('hello'));
                const sigOk = await crypto.subtle.verify('HMAC', hKey, sig, new TextEncoder().encode('hello'));
                const aKey = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, true, ['encrypt', 'decrypt']);
                const iv = crypto.getRandomValues(new Uint8Array(12));
                const ct = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, aKey, new TextEncoder().encode('nero-core'));
                const pt = new TextDecoder().decode(await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, aKey, ct));

                // Deep structuredClone with circular ref + Map/Set/Date
                const orig = { m: new Map([['k', 7]]), s: new Set([1, 2]), d: new Date(1000) };
                orig.self = orig;
                const cloned = structuredClone(orig);
                const cloneOk = cloned !== orig && cloned.self === cloned && cloned.m.get('k') === 7 && cloned.s.has(2) && cloned.d.getTime() === 1000;

                // IndexedDB + CacheStorage
                const idbVal = await new Promise((resolve) => {
                  const req = indexedDB.open('mydb', 1);
                  req.onupgradeneeded = () => req.result.createObjectStore('kv', { keyPath: 'id' });
                  req.onsuccess = () => {
                    const st = req.result.transaction('kv', 'readwrite').objectStore('kv');
                    st.put({ id: 'u1', role: 'admin' }).onsuccess = () => {
                      st.get('u1').onsuccess = (ev) => resolve(ev.target.result && ev.target.result.role);
                    };
                  };
                });
                const c = await caches.open('v1');
                await c.put('/api/x', new Response('cached-ok', { status: 200 }));
                const cachedTxt = await (await c.match('/api/x')).text();

                // BroadcastChannel + TreeWalker + PerformanceObserver + history popstate
                const bc1 = new BroadcastChannel('chan');
                const bc2 = new BroadcastChannel('chan');
                let bcMsg = '';
                bc2.onmessage = (e) => { bcMsg = e.data; };
                bc1.postMessage('ping');

                const tw = document.createTreeWalker(document.getElementById('a'), 1);
                const walked = [];
                let n; while ((n = tw.nextNode())) walked.push(n.textContent);

                let sawPop = false;
                window.addEventListener('popstate', () => { sawPop = true; });
                history.pushState({ p: 1 }, '', '/step1');
                history.pushState({ p: 2 }, '', '/step2#frag');
                history.back();

                let perfCount = 0;
                const po = new PerformanceObserver((list) => { perfCount += list.getEntries().length; });
                po.observe({ entryTypes: ['mark'] });
                performance.mark('boot');
                await Promise.resolve();
                await Promise.resolve();

                document.getElementById('res').textContent = JSON.stringify({
                  sha1: sha1Hex.slice(0, 12), sigOk, pt, cloneOk, idbVal, cachedTxt,
                  bcMsg, walked, sawPop, perfCount, canParse: URL.canParse('https://a.test/x')
                });
                "#,
                "v4-test",
            )],
            true,
        );
        assert!(rep.exceptions.is_empty(), "v4 exceptions: {:?}", rep.exceptions);
        let v: serde_json::Value =
            serde_json::from_str(&doc.inner_text(doc.get_element_by_id("res").unwrap())).unwrap();
        assert_eq!(v["sha1"], "a9993e364706");
        assert_eq!(v["sigOk"], true);
        assert_eq!(v["pt"], "nero-core");
        assert_eq!(v["cloneOk"], true);
        assert_eq!(v["idbVal"], "admin");
        assert_eq!(v["cachedTxt"], "cached-ok");
        assert_eq!(v["bcMsg"], "ping");
        assert_eq!(v["walked"], serde_json::json!(["One", "Two"]));
        assert_eq!(v["sawPop"], true);
        assert!(v["perfCount"].as_u64().unwrap_or(0) >= 1);
        assert_eq!(v["canParse"], true);
    }
}
