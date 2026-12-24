use crate::dom_ops::HostBridge;
pub use crate::dom_ops::{ConsoleEntry, JsDialog, JsNetHandler, JsNetRequest, JsNetResponse};
use crate::value::CdpRemoteObject;
use nero_core::BrowserProfile;
use nero_dom::Document;
use nero_style::Stylesheet;
use rquickjs::{CatchResultExt, CaughtError, Context, Function, Runtime, Value};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
            memory_limit_bytes: 64 * 1024 * 1024,
            max_stack_bytes: 512 * 1024,
            timeout_ms: 5_000,
            max_fetches: 24,
            max_timer_steps: 32,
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
}

#[derive(Debug, Clone, Default)]
pub struct ScriptRunReport {
    pub console: Vec<ConsoleEntry>,
    pub exceptions: Vec<String>,
    pub dialogs: Vec<JsDialog>,
    pub navigated_to: Option<String>,
    pub fetches: usize,
}

/// Mutable browser-tab state bridged into the pooled QuickJS-NG runtime during script execution.
/// Dropped immediately after execution so idle tabs retain **ZERO** JS heap memory.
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
    /// Convenience constructor for tests and direct callers needing default options.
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

/// Standards-compliant QuickJS-NG (ES2023+) pooled browser JavaScript engine.
///
/// Supports `class`/`#private`, `async`/`await`, real `Promise` microtasks, `RegExp`, `Proxy`,
/// `Reflect`, `Symbol`, `BigInt`, `TypedArray`, `WeakMap`/`WeakSet`, `eval`, `Function`, full
/// Chromium DOM/BOM, `fetch()`, `XMLHttpRequest`, `MutationObserver`, `Event` bubbling, `style`
/// proxy, `URL`/`URLSearchParams`, `TextEncoder`/`TextDecoder`, `crypto`, `history`, timers, and
/// uncatchable memory + wall-clock interrupt sandboxing.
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
        let deadline = Instant::now() + Duration::from_millis(opts.timeout_ms.max(50));
        let interrupted = Rc::new(RefCell::new(false));
        let intr_flag = Rc::clone(&interrupted);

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
            if Instant::now() >= deadline {
                *intr_flag.borrow_mut() = true;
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
        let (result, exception) = ctx.with(|ctx| {
            if let Err(e) = install_bridge(&ctx, &bridge) {
                return (CdpRemoteObject::undefined(), Some(e));
            }
            for init in init_scripts {
                let _ = ctx.eval::<(), _>(init.as_str()).catch(&ctx);
                drain_jobs(&rt, &ctx, opts.max_timer_steps);
            }
            let eval_res = ctx.eval::<Value<'_>, _>(source).catch(&ctx);
            match eval_res {
                Ok(mut val) => {
                    // Drain Promise microtasks, timers, and MutationObservers
                    drain_jobs(&rt, &ctx, opts.max_timer_steps);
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
                        drain_jobs(&rt, &ctx, opts.max_timer_steps);
                    }
                    let obj = format_value(&ctx, val);
                    (obj, None)
                }
                Err(err) => {
                    let msg = format_caught_error(err, *interrupted.borrow());
                    (CdpRemoteObject::undefined(), Some(msg))
                }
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

    /// Executes init scripts + ordered page `<script>` tags + `DOMContentLoaded` + `load` +
    /// microtasks/timers/MutationObservers inside **one shared QuickJS-NG session**, then drops
    /// the JS heap completely to preserve zero-idle-RAM per tab.
    pub fn run_scripts(
        host: &mut JsHostState<'_>,
        init_scripts: &[String],
        scripts: &[ScriptEntry],
        fire_lifecycle: bool,
    ) -> ScriptRunReport {
        let opts = host.options.clone();
        let deadline = Instant::now() + Duration::from_millis(opts.timeout_ms.max(50));
        let interrupted = Rc::new(RefCell::new(false));
        let intr_flag = Rc::clone(&interrupted);

        let Ok(rt) = Runtime::new() else {
            return ScriptRunReport {
                exceptions: vec!["failed to initialize QuickJS runtime".into()],
                ..Default::default()
            };
        };
        rt.set_memory_limit(opts.memory_limit_bytes.max(4 * 1024 * 1024));
        rt.set_max_stack_size(opts.max_stack_bytes.max(128 * 1024));
        rt.set_interrupt_handler(Some(Box::new(move || {
            if Instant::now() >= deadline {
                *intr_flag.borrow_mut() = true;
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
        let mut exceptions = Vec::new();

        ctx.with(|ctx| {
            if let Err(e) = install_bridge(&ctx, &bridge) {
                exceptions.push(e);
                return;
            }
            for init in init_scripts {
                if let Err(e) = ctx.eval::<(), _>(init.as_str()).catch(&ctx) {
                    exceptions.push(format_caught_error(e, *interrupted.borrow()));
                }
                if *interrupted.borrow() {
                    return;
                }
                drain_jobs(&rt, &ctx, opts.max_timer_steps);
            }
            for script in scripts {
                if script.source.trim().is_empty() {
                    continue;
                }
                if let Err(e) = ctx.eval::<(), _>(script.source.as_str()).catch(&ctx) {
                    exceptions.push(format!(
                        "{}: {}",
                        script.origin,
                        format_caught_error(e, *interrupted.borrow())
                    ));
                    if *interrupted.borrow() {
                        return;
                    }
                }
                drain_jobs(&rt, &ctx, opts.max_timer_steps / 4 + 2);
            }
            if fire_lifecycle && !*interrupted.borrow() {
                let _ = ctx
                    .eval::<(), _>("globalThis.__neroDispatchLifecycle('DOMContentLoaded');")
                    .catch(&ctx);
                drain_jobs(&rt, &ctx, opts.max_timer_steps);
                let _ = ctx
                    .eval::<(), _>("globalThis.__neroDispatchLifecycle('load');")
                    .catch(&ctx);
                drain_jobs(&rt, &ctx, opts.max_timer_steps);
            }
        });

        let fetches = bridge.borrow().fetch_count;
        restore_bridge(host, bridge);

        ScriptRunReport {
            console: host.console.clone(),
            exceptions,
            dialogs: host.dialogs.clone(),
            navigated_to: host.navigated_to.clone(),
            fetches,
        }
    }
}

fn take_bridge(host: &mut JsHostState<'_>) -> HostBridge {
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

fn install_bridge<'js>(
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

fn drain_jobs<'js>(_rt: &Runtime, ctx: &rquickjs::Ctx<'js>, max_timers: usize) {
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

fn format_value<'js>(ctx: &rquickjs::Ctx<'js>, val: Value<'js>) -> CdpRemoteObject {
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

fn format_caught_error(err: CaughtError<'_>, was_interrupted: bool) -> String {
    if was_interrupted {
        return "execution step budget exceeded (timeout interrupt)".into();
    }
    match err {
        CaughtError::Exception(ex) => {
            let msg = ex
                .message()
                .unwrap_or_else(|| format!("{ex:?}"));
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
}
