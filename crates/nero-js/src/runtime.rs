use crate::ast::{AssignOp, BinOp, Expr, ObjEntry, Stmt, UnaryOp, UpdateOp};
use crate::lexer::TemplatePart;
use crate::parser::parse_program;
use crate::value::{CdpRemoteObject, HostKind, JsFunction, JsValue, Scope};
use base64::Engine;
use nero_core::{intern_lower, sym, BrowserProfile, NeroError, Result};
use nero_dom::{Document, NodeId, NodeKind};
use nero_layout::LayoutTree;
use nero_style::{matches_selector, query_selector, query_selector_all, StyleEngine};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsoleEntry {
    pub level: String,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalResult {
    pub result: CdpRemoteObject,
    pub console: Vec<ConsoleEntry>,
    pub exception: Option<String>,
    pub steps_executed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navigated_to: Option<String>,
}

/// Mutable browser-tab state bridged into the pooled JS runtime during script execution.
/// Dropped immediately after execution so idle tabs retain ZERO JS heap memory.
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
}

enum Flow {
    None,
    Return(JsValue),
    Break,
    Continue,
    Throw(JsValue),
}

/// Lightweight, sandboxed, pooled ECMAScript + Chromium DOM/BOM runtime.
pub struct JsRuntime<'a, 'b> {
    host: &'b mut JsHostState<'a>,
    global: Rc<RefCell<Scope>>,
    listeners: HashMap<(u32, String), Vec<JsValue>>,
    steps: usize,
    max_steps: usize,
    call_depth: usize,
    started_at: Instant,
}

impl<'a, 'b> JsRuntime<'a, 'b> {
    pub fn evaluate(host: &'b mut JsHostState<'a>, source: &str) -> EvalResult {
        let mut rt = Self {
            host,
            global: Self::build_global_scope(),
            listeners: HashMap::new(),
            steps: 0,
            max_steps: 250_000,
            call_depth: 0,
            started_at: Instant::now(),
        };

        let stmts = match parse_program(source) {
            Ok(s) => s,
            Err(e) => {
                return EvalResult {
                    result: JsValue::Undefined.to_cdp_remote_object(),
                    console: std::mem::take(&mut rt.host.console),
                    exception: Some(e.to_string()),
                    steps_executed: rt.steps,
                    navigated_to: rt.host.navigated_to.clone(),
                };
            }
        };

        let scope = Rc::clone(&rt.global);
        // ECMAScript function declaration hoisting before executing program statements
        hoist_functions(&stmts, &scope);

        let mut last = JsValue::Undefined;
        for stmt in &stmts {
            match rt.exec_stmt(stmt, &scope) {
                Ok((val, Flow::None)) => last = val,
                Ok((_, Flow::Return(v))) => {
                    last = v;
                    break;
                }
                Ok((_, Flow::Throw(err))) => {
                    return EvalResult {
                        result: JsValue::Undefined.to_cdp_remote_object(),
                        console: std::mem::take(&mut rt.host.console),
                        exception: Some(err.to_js_string()),
                        steps_executed: rt.steps,
                        navigated_to: rt.host.navigated_to.clone(),
                    };
                }
                Ok(_) => break,
                Err(e) => {
                    return EvalResult {
                        result: JsValue::Undefined.to_cdp_remote_object(),
                        console: std::mem::take(&mut rt.host.console),
                        exception: Some(e.to_string()),
                        steps_executed: rt.steps,
                        navigated_to: rt.host.navigated_to.clone(),
                    };
                }
            }
        }

        EvalResult {
            result: last.to_cdp_remote_object(),
            console: std::mem::take(&mut rt.host.console),
            exception: None,
            steps_executed: rt.steps,
            navigated_to: rt.host.navigated_to.clone(),
        }
    }

    fn build_global_scope() -> Rc<RefCell<Scope>> {
        let g = Scope::new(None);
        Scope::define(&g, "window", JsValue::HostObject(HostKind::Window));
        Scope::define(&g, "globalThis", JsValue::HostObject(HostKind::Window));
        Scope::define(&g, "self", JsValue::HostObject(HostKind::Window));
        Scope::define(&g, "document", JsValue::HostObject(HostKind::Document));
        Scope::define(&g, "navigator", JsValue::HostObject(HostKind::Navigator));
        Scope::define(&g, "location", JsValue::HostObject(HostKind::Location));
        Scope::define(&g, "screen", JsValue::HostObject(HostKind::Screen));
        Scope::define(&g, "console", JsValue::HostObject(HostKind::Console));
        Scope::define(&g, "localStorage", JsValue::HostObject(HostKind::LocalStorage));
        Scope::define(&g, "sessionStorage", JsValue::HostObject(HostKind::SessionStorage));
        Scope::define(&g, "performance", JsValue::HostObject(HostKind::Performance));
        Scope::define(&g, "chrome", JsValue::HostObject(HostKind::Chrome));
        Scope::define(&g, "Math", JsValue::HostObject(HostKind::Math));
        Scope::define(&g, "JSON", JsValue::HostObject(HostKind::Json));
        Scope::define(&g, "Object", JsValue::HostObject(HostKind::ObjectCtor));
        Scope::define(&g, "Array", JsValue::HostObject(HostKind::ArrayCtor));
        Scope::define(&g, "Date", JsValue::HostObject(HostKind::DateCtor));
        Scope::define(&g, "Promise", JsValue::HostObject(HostKind::PromiseCtor));
        Scope::define(&g, "NaN", JsValue::Number(f64::NAN));
        Scope::define(&g, "Infinity", JsValue::Number(f64::INFINITY));
        for name in [
            "parseInt",
            "parseFloat",
            "isNaN",
            "isFinite",
            "Number",
            "String",
            "Boolean",
            "encodeURIComponent",
            "decodeURIComponent",
            "btoa",
            "atob",
            "setTimeout",
            "clearTimeout",
            "getComputedStyle",
        ] {
            Scope::define(&g, name, JsValue::NativeFn(name.into()));
        }
        g
    }

    fn tick(&mut self) -> Result<()> {
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err(NeroError::JavaScript(
                "execution step budget exceeded (250,000 steps)".into(),
            ));
        }
        Ok(())
    }

    fn exec_stmt(&mut self, stmt: &Stmt, scope: &Rc<RefCell<Scope>>) -> Result<(JsValue, Flow)> {
        self.tick()?;
        match stmt {
            Stmt::Empty => Ok((JsValue::Undefined, Flow::None)),
            Stmt::Expr(e) => Ok((self.eval_expr(e, scope)?, Flow::None)),
            Stmt::VarDecl { name, init } => {
                let v = match init {
                    Some(e) => self.eval_expr(e, scope)?,
                    None => JsValue::Undefined,
                };
                Scope::define(scope, name, v);
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::DestructureObj { fields, init } => {
                let obj = self.eval_expr(init, scope)?;
                for (prop, local) in fields {
                    let val = self.get_member(&obj, prop)?;
                    Scope::define(scope, local, val);
                }
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::DestructureArr { names, init } => {
                let arr = self.eval_expr(init, scope)?;
                for (i, name) in names.iter().enumerate() {
                    let val = self.get_index(&arr, &JsValue::Number(i as f64))?;
                    Scope::define(scope, name, val);
                }
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::Block(stmts) => {
                let inner = Scope::new(Some(Rc::clone(scope)));
                hoist_functions(stmts, &inner);
                let mut last = JsValue::Undefined;
                for s in stmts {
                    let (v, f) = self.exec_stmt(s, &inner)?;
                    if !matches!(f, Flow::None) {
                        return Ok((v, f));
                    }
                    last = v;
                }
                Ok((last, Flow::None))
            }
            Stmt::DoWhile { body, cond } => {
                loop {
                    let (_, f) = self.exec_stmt(body, scope)?;
                    match f {
                        Flow::None | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok((JsValue::Undefined, other)),
                    }
                    if !self.eval_expr(cond, scope)?.is_truthy() {
                        break;
                    }
                }
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::Switch { disc, cases } => {
                let target = self.eval_expr(disc, scope)?;
                let mut matched = false;
                let mut default_idx = None;
                for (i, (test, _)) in cases.iter().enumerate() {
                    if let Some(expr) = test {
                        if self.eval_expr(expr, scope)?.strict_eq(&target) {
                            matched = true;
                            for (_, stmts) in &cases[i..] {
                                for s in stmts {
                                    let (_, f) = self.exec_stmt(s, scope)?;
                                    match f {
                                        Flow::None => {}
                                        Flow::Break => return Ok((JsValue::Undefined, Flow::None)),
                                        other => return Ok((JsValue::Undefined, other)),
                                    }
                                }
                            }
                            break;
                        }
                    } else {
                        default_idx = Some(i);
                    }
                }
                if !matched {
                    if let Some(di) = default_idx {
                        for (_, stmts) in &cases[di..] {
                            for s in stmts {
                                let (_, f) = self.exec_stmt(s, scope)?;
                                match f {
                                    Flow::None => {}
                                    Flow::Break => return Ok((JsValue::Undefined, Flow::None)),
                                    other => return Ok((JsValue::Undefined, other)),
                                }
                            }
                        }
                    }
                }
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if self.eval_expr(cond, scope)?.is_truthy() {
                    self.exec_stmt(then_branch, scope)
                } else if let Some(eb) = else_branch {
                    self.exec_stmt(eb, scope)
                } else {
                    Ok((JsValue::Undefined, Flow::None))
                }
            }
            Stmt::While { cond, body } => {
                while self.eval_expr(cond, scope)?.is_truthy() {
                    let (_, f) = self.exec_stmt(body, scope)?;
                    match f {
                        Flow::None | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok((JsValue::Undefined, other)),
                    }
                }
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::For {
                init,
                cond,
                update,
                body,
            } => {
                let loop_scope = Scope::new(Some(Rc::clone(scope)));
                if let Some(i) = init {
                    self.exec_stmt(i, &loop_scope)?;
                }
                loop {
                    if let Some(c) = cond {
                        if !self.eval_expr(c, &loop_scope)?.is_truthy() {
                            break;
                        }
                    }
                    let (_, f) = self.exec_stmt(body, &loop_scope)?;
                    match f {
                        Flow::None | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok((JsValue::Undefined, other)),
                    }
                    if let Some(u) = update {
                        self.eval_expr(u, &loop_scope)?;
                    }
                }
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::ForOf {
                var,
                iterable,
                is_in,
                body,
            } => {
                let val = self.eval_expr(iterable, scope)?;
                let items: Vec<JsValue> = match val {
                    JsValue::Array(arr) => {
                        if *is_in {
                            (0..arr.borrow().len())
                                .map(|i| JsValue::String(i.to_string()))
                                .collect()
                        } else {
                            arr.borrow().clone()
                        }
                    }
                    JsValue::Object(obj) => obj
                        .borrow()
                        .keys()
                        .map(|k| JsValue::String(k.clone()))
                        .collect(),
                    JsValue::Set(set) => {
                        if *is_in {
                            Vec::new()
                        } else {
                            set.borrow().clone()
                        }
                    }
                    JsValue::Map(m) => {
                        if *is_in {
                            Vec::new()
                        } else {
                            m.borrow()
                                .iter()
                                .map(|(k, v)| {
                                    JsValue::Array(Rc::new(RefCell::new(vec![
                                        JsValue::String(k.clone()),
                                        v.clone(),
                                    ])))
                                })
                                .collect()
                        }
                    }
                    JsValue::String(s) => s
                        .chars()
                        .map(|c| JsValue::String(c.to_string()))
                        .collect(),
                    _ => Vec::new(),
                };
                for item in items {
                    let iter_scope = Scope::new(Some(Rc::clone(scope)));
                    Scope::define(&iter_scope, var, item);
                    let (_, f) = self.exec_stmt(body, &iter_scope)?;
                    match f {
                        Flow::None | Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok((JsValue::Undefined, other)),
                    }
                }
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::FnDecl { name, params, body } => {
                let func = JsValue::Function(Rc::new(JsFunction {
                    name: Some(name.clone()),
                    params: params.clone(),
                    body: body.clone(),
                    env: Rc::clone(scope),
                }));
                Scope::define(scope, name, func);
                Ok((JsValue::Undefined, Flow::None))
            }
            Stmt::Return(expr) => {
                let v = match expr {
                    Some(e) => self.eval_expr(e, scope)?,
                    None => JsValue::Undefined,
                };
                Ok((JsValue::Undefined, Flow::Return(v)))
            }
            Stmt::Break => Ok((JsValue::Undefined, Flow::Break)),
            Stmt::Continue => Ok((JsValue::Undefined, Flow::Continue)),
            Stmt::Throw(e) => {
                let v = self.eval_expr(e, scope)?;
                Ok((JsValue::Undefined, Flow::Throw(v)))
            }
            Stmt::Try {
                try_block,
                catch_var,
                catch_block,
                finally_block,
            } => {
                let mut flow = Flow::None;
                let inner = Scope::new(Some(Rc::clone(scope)));
                for s in try_block {
                    match self.exec_stmt(s, &inner) {
                        Ok((_, Flow::None)) => {}
                        Ok((_, f)) => {
                            flow = f;
                            break;
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            // Security invariant: never let hostile JS swallow sandbox exhaustion limits
                            if msg.contains("execution step budget exceeded")
                                || msg.contains("Maximum call stack size exceeded")
                            {
                                return Err(e);
                            }
                            flow = Flow::Throw(JsValue::String(msg));
                            break;
                        }
                    }
                }
                if let Flow::Throw(err_val) = flow {
                    if let Some(cb) = catch_block {
                        let cs = Scope::new(Some(Rc::clone(scope)));
                        if let Some(cv) = catch_var {
                            Scope::define(&cs, cv, err_val);
                        }
                        flow = Flow::None;
                        for s in cb {
                            let (_, f) = self.exec_stmt(s, &cs)?;
                            if !matches!(f, Flow::None) {
                                flow = f;
                                break;
                            }
                        }
                    } else {
                        flow = Flow::Throw(err_val);
                    }
                }
                if let Some(fb) = finally_block {
                    let fs = Scope::new(Some(Rc::clone(scope)));
                    for s in fb {
                        let (_, f) = self.exec_stmt(s, &fs)?;
                        if !matches!(f, Flow::None) {
                            flow = f;
                            break;
                        }
                    }
                }
                Ok((JsValue::Undefined, flow))
            }
        }
    }

    fn eval_expr(&mut self, expr: &Expr, scope: &Rc<RefCell<Scope>>) -> Result<JsValue> {
        self.tick()?;
        match expr {
            Expr::Undefined => Ok(JsValue::Undefined),
            Expr::Null => Ok(JsValue::Null),
            Expr::Bool(b) => Ok(JsValue::Bool(*b)),
            Expr::Number(n) => Ok(JsValue::Number(*n)),
            Expr::String(s) => Ok(JsValue::String(s.clone())),
            Expr::Template(parts) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        TemplatePart::Literal(l) => out.push_str(l),
                        TemplatePart::Expr(code) => {
                            if let Ok(stmts) = parse_program(code) {
                                if let Some(Stmt::Expr(e)) = stmts.first() {
                                    let v = self.eval_expr(e, scope)?;
                                    out.push_str(&v.to_js_string());
                                }
                            }
                        }
                    }
                }
                Ok(JsValue::String(out))
            }
            Expr::Ident(name) => {
                if let Some(v) = Scope::get(scope, name) {
                    return Ok(v);
                }
                // Check window properties
                self.get_host_prop(&HostKind::Window, name)
            }
            Expr::Spread(inner) => self.eval_expr(inner, scope),
            Expr::Array(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for item in items {
                    if let Expr::Spread(inner) = item {
                        match self.eval_expr(inner, scope)? {
                            JsValue::Array(a) => vals.extend(a.borrow().iter().cloned()),
                            JsValue::Set(s) => vals.extend(s.borrow().iter().cloned()),
                            other => vals.push(other),
                        }
                    } else {
                        vals.push(self.eval_expr(item, scope)?);
                    }
                }
                Ok(JsValue::Array(Rc::new(RefCell::new(vals))))
            }
            Expr::Object(entries) => {
                let mut map = HashMap::with_capacity(entries.len());
                for entry in entries {
                    match entry {
                        ObjEntry::Prop(k, v) => {
                            map.insert(k.clone(), self.eval_expr(v, scope)?);
                        }
                        ObjEntry::Computed(ke, ve) => {
                            let k = self.eval_expr(ke, scope)?.to_js_string();
                            let v = self.eval_expr(ve, scope)?;
                            map.insert(k, v);
                        }
                        ObjEntry::Spread(se) => {
                            if let JsValue::Object(src) = self.eval_expr(se, scope)? {
                                for (k, v) in src.borrow().iter() {
                                    map.insert(k.clone(), v.clone());
                                }
                            }
                        }
                    }
                }
                Ok(JsValue::Object(Rc::new(RefCell::new(map))))
            }
            Expr::Function { name, params, body } => Ok(JsValue::Function(Rc::new(JsFunction {
                name: name.clone(),
                params: params.clone(),
                body: body.clone(),
                env: Rc::clone(scope),
            }))),
            Expr::Unary { op, expr } => match op {
                UnaryOp::Typeof => {
                    let v = match expr.as_ref() {
                        Expr::Ident(n) => Scope::get(scope, n).unwrap_or(JsValue::Undefined),
                        other => self.eval_expr(other, scope)?,
                    };
                    Ok(JsValue::String(v.type_of().into()))
                }
                UnaryOp::Neg => Ok(JsValue::Number(-self.eval_expr(expr, scope)?.to_number())),
                UnaryOp::Pos => Ok(JsValue::Number(self.eval_expr(expr, scope)?.to_number())),
                UnaryOp::Not => Ok(JsValue::Bool(!self.eval_expr(expr, scope)?.is_truthy())),
                UnaryOp::Void => {
                    self.eval_expr(expr, scope)?;
                    Ok(JsValue::Undefined)
                }
                UnaryOp::Delete => {
                    if let Expr::Member {
                        object, property, ..
                    } = expr.as_ref()
                    {
                        if let JsValue::Object(map) = self.eval_expr(object, scope)? {
                            map.borrow_mut().remove(property);
                        }
                    }
                    Ok(JsValue::Bool(true))
                }
            },
            Expr::Binary { op, left, right } => self.eval_binary(*op, left, right, scope),
            Expr::Conditional {
                cond,
                then_expr,
                else_expr,
            } => {
                if self.eval_expr(cond, scope)?.is_truthy() {
                    self.eval_expr(then_expr, scope)
                } else {
                    self.eval_expr(else_expr, scope)
                }
            }
            Expr::Assign { op, target, value } => {
                let rhs = self.eval_expr(value, scope)?;
                let final_val = if *op == AssignOp::Assign {
                    rhs
                } else {
                    let cur = self.eval_expr(target, scope)?;
                    match op {
                        AssignOp::AddAssign => add_values(cur, rhs),
                        AssignOp::SubAssign => JsValue::Number(cur.to_number() - rhs.to_number()),
                        AssignOp::MulAssign => JsValue::Number(cur.to_number() * rhs.to_number()),
                        AssignOp::DivAssign => JsValue::Number(cur.to_number() / rhs.to_number()),
                        AssignOp::Assign => unreachable!(),
                    }
                };
                self.assign_target(target, final_val.clone(), scope)?;
                Ok(final_val)
            }
            Expr::Update { op, target, prefix } => {
                let cur = self.eval_expr(target, scope)?.to_number();
                let next = match op {
                    UpdateOp::Inc => cur + 1.0,
                    UpdateOp::Dec => cur - 1.0,
                };
                self.assign_target(target, JsValue::Number(next), scope)?;
                Ok(JsValue::Number(if *prefix { next } else { cur }))
            }
            Expr::Member {
                object,
                property,
                optional,
            } => {
                let obj = self.eval_expr(object, scope)?;
                if *optional && obj.is_nullish() {
                    return Ok(JsValue::Undefined);
                }
                self.get_member(&obj, property)
            }
            Expr::Index {
                object,
                index,
                optional,
            } => {
                let obj = self.eval_expr(object, scope)?;
                if *optional && obj.is_nullish() {
                    return Ok(JsValue::Undefined);
                }
                let idx = self.eval_expr(index, scope)?;
                self.get_index(&obj, &idx)
            }
            Expr::Call {
                callee,
                args,
                optional,
            } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    if let Expr::Spread(inner) = a {
                        match self.eval_expr(inner, scope)? {
                            JsValue::Array(arr) => eval_args.extend(arr.borrow().iter().cloned()),
                            JsValue::Set(set) => eval_args.extend(set.borrow().iter().cloned()),
                            other => eval_args.push(other),
                        }
                    } else {
                        eval_args.push(self.eval_expr(a, scope)?);
                    }
                }
                match callee.as_ref() {
                    Expr::Member {
                        object,
                        property,
                        optional: mem_opt,
                    } => {
                        let recv = self.eval_expr(object, scope)?;
                        if (*optional || *mem_opt) && recv.is_nullish() {
                            return Ok(JsValue::Undefined);
                        }
                        self.call_method(&recv, property, eval_args)
                    }
                    _ => {
                        let func = self.eval_expr(callee, scope)?;
                        if *optional && func.is_nullish() {
                            return Ok(JsValue::Undefined);
                        }
                        self.call_value(&func, eval_args)
                    }
                }
            }
            Expr::New { callee, args } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.eval_expr(a, scope)?);
                }
                if let Expr::Ident(name) = callee.as_ref() {
                    if name == "URL" {
                        let raw = eval_args.first().map(|v| v.to_js_string()).unwrap_or_default();
                        let base = eval_args.get(1).map(|v| v.to_js_string());
                        let parsed = if let Some(b) = base {
                            Url::parse(&b).and_then(|bu| bu.join(&raw))
                        } else {
                            Url::parse(&raw)
                        };
                        if let Ok(u) = parsed {
                            let pairs: Vec<(String, String)> = u
                                .query_pairs()
                                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                                .collect();
                            let mut m = HashMap::new();
                            m.insert("href".into(), JsValue::String(u.to_string()));
                            m.insert("protocol".into(), JsValue::String(format!("{}:", u.scheme())));
                            m.insert("hostname".into(), JsValue::String(u.host_str().unwrap_or("").into()));
                            m.insert("pathname".into(), JsValue::String(u.path().into()));
                            m.insert("search".into(), JsValue::String(u.query().map(|q| format!("?{q}")).unwrap_or_default()));
                            m.insert("hash".into(), JsValue::String(u.fragment().map(|f| format!("#{f}")).unwrap_or_default()));
                            m.insert("origin".into(), JsValue::String(u.origin().ascii_serialization()));
                            m.insert("searchParams".into(), JsValue::UrlSearchParams(Rc::new(RefCell::new(pairs))));
                            return Ok(JsValue::Object(Rc::new(RefCell::new(m))));
                        }
                    }
                    if name == "URLSearchParams" {
                        let pairs = parse_url_search_params_init(eval_args.first());
                        return Ok(JsValue::UrlSearchParams(Rc::new(RefCell::new(pairs))));
                    }
                    if matches!(name.as_str(), "Error" | "TypeError" | "RangeError") {
                        let msg = eval_args.first().map(|v| v.to_js_string()).unwrap_or_default();
                        let mut m = HashMap::new();
                        m.insert("name".into(), JsValue::String(name.clone()));
                        m.insert("message".into(), JsValue::String(msg));
                        return Ok(JsValue::Object(Rc::new(RefCell::new(m))));
                    }
                    if name == "Date" {
                        return Ok(JsValue::Number(now_ms() as f64));
                    }
                    if name == "Map" {
                        let mut m = HashMap::new();
                        if let Some(JsValue::Array(entries)) = eval_args.first() {
                            for pair in entries.borrow().iter() {
                                if let JsValue::Array(p) = pair {
                                    let pb = p.borrow();
                                    if pb.len() >= 2 {
                                        m.insert(pb[0].to_js_string(), pb[1].clone());
                                    }
                                }
                            }
                        }
                        return Ok(JsValue::Map(Rc::new(RefCell::new(m))));
                    }
                    if name == "Set" {
                        let mut items = Vec::new();
                        if let Some(JsValue::Array(init)) = eval_args.first() {
                            for v in init.borrow().iter() {
                                if !items.iter().any(|x: &JsValue| x.strict_eq(v)) {
                                    items.push(v.clone());
                                }
                            }
                        }
                        return Ok(JsValue::Set(Rc::new(RefCell::new(items))));
                    }
                }
                Ok(JsValue::Object(Rc::new(RefCell::new(HashMap::new()))))
            }
        }
    }

    fn eval_binary(
        &mut self,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        scope: &Rc<RefCell<Scope>>,
    ) -> Result<JsValue> {
        // Short-circuiting operators
        match op {
            BinOp::And => {
                let l = self.eval_expr(left, scope)?;
                return if l.is_truthy() {
                    self.eval_expr(right, scope)
                } else {
                    Ok(l)
                };
            }
            BinOp::Or => {
                let l = self.eval_expr(left, scope)?;
                return if l.is_truthy() {
                    Ok(l)
                } else {
                    self.eval_expr(right, scope)
                };
            }
            BinOp::Nullish => {
                let l = self.eval_expr(left, scope)?;
                return if l.is_nullish() {
                    self.eval_expr(right, scope)
                } else {
                    Ok(l)
                };
            }
            _ => {}
        }

        let l = self.eval_expr(left, scope)?;
        let r = self.eval_expr(right, scope)?;
        Ok(match op {
            BinOp::Add => add_values(l, r),
            BinOp::Sub => JsValue::Number(l.to_number() - r.to_number()),
            BinOp::Mul => JsValue::Number(l.to_number() * r.to_number()),
            BinOp::Div => JsValue::Number(l.to_number() / r.to_number()),
            BinOp::Mod => JsValue::Number(l.to_number() % r.to_number()),
            BinOp::Pow => JsValue::Number(l.to_number().powf(r.to_number())),
            BinOp::StrictEq => JsValue::Bool(l.strict_eq(&r)),
            BinOp::StrictNe => JsValue::Bool(!l.strict_eq(&r)),
            BinOp::Eq => JsValue::Bool(l.loose_eq(&r)),
            BinOp::Ne => JsValue::Bool(!l.loose_eq(&r)),
            BinOp::Lt => match (&l, &r) {
                (JsValue::String(a), JsValue::String(b)) => JsValue::Bool(a < b),
                _ => JsValue::Bool(l.to_number() < r.to_number()),
            },
            BinOp::Le => match (&l, &r) {
                (JsValue::String(a), JsValue::String(b)) => JsValue::Bool(a <= b),
                _ => JsValue::Bool(l.to_number() <= r.to_number()),
            },
            BinOp::Gt => match (&l, &r) {
                (JsValue::String(a), JsValue::String(b)) => JsValue::Bool(a > b),
                _ => JsValue::Bool(l.to_number() > r.to_number()),
            },
            BinOp::Ge => match (&l, &r) {
                (JsValue::String(a), JsValue::String(b)) => JsValue::Bool(a >= b),
                _ => JsValue::Bool(l.to_number() >= r.to_number()),
            },
            BinOp::In => {
                let key = l.to_js_string();
                match r {
                    JsValue::Object(o) => JsValue::Bool(o.borrow().contains_key(&key)),
                    _ => JsValue::Bool(false),
                }
            }
            _ => JsValue::Undefined,
        })
    }

    fn assign_target(
        &mut self,
        target: &Expr,
        val: JsValue,
        scope: &Rc<RefCell<Scope>>,
    ) -> Result<()> {
        match target {
            Expr::Ident(name) => {
                if !Scope::set(scope, name, val.clone()) {
                    Scope::define(&self.global, name, val);
                }
            }
            Expr::Member {
                object, property, ..
            } => {
                let obj = self.eval_expr(object, scope)?;
                self.set_member(&obj, property, val)?;
            }
            Expr::Index { object, index, .. } => {
                let obj = self.eval_expr(object, scope)?;
                let idx = self.eval_expr(index, scope)?;
                match obj {
                    JsValue::Array(arr) => {
                        let i = idx.to_number() as usize;
                        let mut a = arr.borrow_mut();
                        if i >= a.len() {
                            a.resize(i + 1, JsValue::Undefined);
                        }
                        a[i] = val;
                    }
                    JsValue::Object(o) => {
                        o.borrow_mut().insert(idx.to_js_string(), val);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn get_member(&mut self, obj: &JsValue, prop: &str) -> Result<JsValue> {
        match obj {
            JsValue::Object(map) => Ok(map.borrow().get(prop).cloned().unwrap_or(JsValue::Undefined)),
            JsValue::Array(arr) => {
                if prop == "length" {
                    Ok(JsValue::Number(arr.borrow().len() as f64))
                } else {
                    Ok(JsValue::Undefined)
                }
            }
            JsValue::Map(m) => {
                if prop == "size" {
                    Ok(JsValue::Number(m.borrow().len() as f64))
                } else {
                    Ok(JsValue::Undefined)
                }
            }
            JsValue::Set(s) => {
                if prop == "size" {
                    Ok(JsValue::Number(s.borrow().len() as f64))
                } else {
                    Ok(JsValue::Undefined)
                }
            }
            JsValue::String(s) => {
                if prop == "length" {
                    Ok(JsValue::Number(s.encode_utf16().count() as f64))
                } else {
                    Ok(JsValue::Undefined)
                }
            }
            JsValue::DomNode(id) => Ok(self.get_dom_prop(*id, prop)),
            JsValue::HostObject(kind) => self.get_host_prop(kind, prop),
            _ => Ok(JsValue::Undefined),
        }
    }

    fn set_member(&mut self, obj: &JsValue, prop: &str, val: JsValue) -> Result<()> {
        match obj {
            JsValue::Object(map) => {
                map.borrow_mut().insert(prop.to_string(), val);
            }
            JsValue::DomNode(id) => self.set_dom_prop(*id, prop, val),
            JsValue::HostObject(HostKind::Document) => match prop {
                "title" => self.host.doc.set_title(&val.to_js_string()),
                "cookie" => self.host.set_cookies.push(val.to_js_string()),
                _ => {}
            },
            JsValue::HostObject(HostKind::Location) => {
                if prop == "href" {
                    let next = val.to_js_string();
                    self.host.navigated_to = Some(next.clone());
                    *self.host.url = next;
                }
            }
            JsValue::HostObject(HostKind::Window) => {
                Scope::define(&self.global, prop, val);
            }
            _ => {}
        }
        Ok(())
    }

    fn get_index(&mut self, obj: &JsValue, idx: &JsValue) -> Result<JsValue> {
        match obj {
            JsValue::Array(arr) => {
                let i = idx.to_number();
                if i >= 0.0 && i.fract() == 0.0 {
                    Ok(arr.borrow().get(i as usize).cloned().unwrap_or(JsValue::Undefined))
                } else {
                    self.get_member(obj, &idx.to_js_string())
                }
            }
            JsValue::String(s) => {
                let i = idx.to_number() as usize;
                Ok(s.chars()
                    .nth(i)
                    .map(|c| JsValue::String(c.to_string()))
                    .unwrap_or(JsValue::Undefined))
            }
            _ => self.get_member(obj, &idx.to_js_string()),
        }
    }

    fn get_dom_prop(&self, id: NodeId, prop: &str) -> JsValue {
        let Some(node) = self.host.doc.get(id) else {
            return JsValue::Undefined;
        };
        match prop {
            "tagName" | "nodeName" => JsValue::String(node.tag.as_str().to_ascii_uppercase()),
            "id" => JsValue::String(self.host.doc.id_attr(id).unwrap_or("").into()),
            "className" => JsValue::String(self.host.doc.class_attr(id).unwrap_or("").into()),
            "classList" => JsValue::HostObject(HostKind::ClassList(id)),
            "textContent" => JsValue::String(self.host.doc.text_content(id)),
            "innerText" => JsValue::String(self.host.doc.inner_text(id)),
            "innerHTML" => JsValue::String(self.host.doc.inner_html(id)),
            "outerHTML" => JsValue::String(self.host.doc.outer_html(id)),
            "value" => JsValue::String(self.host.doc.form_value(id)),
            "checked" => JsValue::Bool(self.host.doc.is_checked(id)),
            "disabled" => JsValue::Bool(self.host.doc.is_disabled(id)),
            "href" => JsValue::String(self.host.doc.get_attr(id, sym::HREF).unwrap_or("").into()),
            "src" => JsValue::String(self.host.doc.get_attr(id, sym::SRC).unwrap_or("").into()),
            "name" => JsValue::String(self.host.doc.get_attr(id, sym::NAME).unwrap_or("").into()),
            "type" => JsValue::String(self.host.doc.get_attr(id, sym::TYPE).unwrap_or("").into()),
            "parentElement" | "parentNode" => node
                .parent
                .map(JsValue::DomNode)
                .unwrap_or(JsValue::Null),
            "children" => {
                let kids: Vec<JsValue> = self
                    .host
                    .doc
                    .element_children(id)
                    .map(JsValue::DomNode)
                    .collect();
                JsValue::Array(Rc::new(RefCell::new(kids)))
            }
            "childElementCount" => {
                JsValue::Number(self.host.doc.element_children(id).count() as f64)
            }
            "firstElementChild" => self
                .host
                .doc
                .element_children(id)
                .next()
                .map(JsValue::DomNode)
                .unwrap_or(JsValue::Null),
            "lastElementChild" => self
                .host
                .doc
                .element_children(id)
                .last()
                .map(JsValue::DomNode)
                .unwrap_or(JsValue::Null),
            "nextElementSibling" => {
                let mut s = node.next_sibling;
                while let Some(nid) = s {
                    if self.host.doc.node(nid).kind == NodeKind::Element {
                        return JsValue::DomNode(nid);
                    }
                    s = self.host.doc.node(nid).next_sibling;
                }
                JsValue::Null
            }
            "previousElementSibling" => {
                let mut s = node.prev_sibling;
                while let Some(nid) = s {
                    if self.host.doc.node(nid).kind == NodeKind::Element {
                        return JsValue::DomNode(nid);
                    }
                    s = self.host.doc.node(nid).prev_sibling;
                }
                JsValue::Null
            }
            "dataset" => {
                let mut map = HashMap::new();
                for (k, v) in self.host.doc.attrs_iter(id) {
                    if let Some(rest) = k.as_str().strip_prefix("data-") {
                        map.insert(camel_case(rest), JsValue::String(v.to_string()));
                    }
                }
                JsValue::Object(Rc::new(RefCell::new(map)))
            }
            _ => JsValue::Undefined,
        }
    }

    fn set_dom_prop(&mut self, id: NodeId, prop: &str, val: JsValue) {
        let s = val.to_js_string();
        match prop {
            "id" => self.host.doc.set_attr(id, sym::ID, &s),
            "className" => self.host.doc.set_attr(id, sym::CLASS, &s),
            "textContent" | "innerText" => self.host.doc.set_text_content(id, &s),
            "innerHTML" => self.host.doc.set_inner_html(id, &s),
            "outerHTML" => self.host.doc.set_outer_html(id, &s),
            "value" => self.host.doc.set_form_value(id, s),
            "checked" => self.host.doc.set_checked(id, val.is_truthy()),
            "disabled" => {
                if val.is_truthy() {
                    self.host.doc.set_attr(id, sym::DISABLED, "");
                } else {
                    self.host.doc.remove_attr(id, sym::DISABLED);
                }
            }
            "href" => self.host.doc.set_attr(id, sym::HREF, &s),
            "src" => self.host.doc.set_attr(id, sym::SRC, &s),
            _ => {}
        }
    }

    fn get_host_prop(&self, kind: &HostKind, prop: &str) -> Result<JsValue> {
        Ok(match kind {
            HostKind::Window => match prop {
                "innerWidth" | "outerWidth" => JsValue::Number(self.host.profile.viewport.width as f64),
                "innerHeight" | "outerHeight" => JsValue::Number(self.host.profile.viewport.height as f64),
                "devicePixelRatio" => JsValue::Number(self.host.profile.viewport.device_scale_factor as f64),
                "document" => JsValue::HostObject(HostKind::Document),
                "navigator" => JsValue::HostObject(HostKind::Navigator),
                "location" => JsValue::HostObject(HostKind::Location),
                "screen" => JsValue::HostObject(HostKind::Screen),
                "localStorage" => JsValue::HostObject(HostKind::LocalStorage),
                "sessionStorage" => JsValue::HostObject(HostKind::SessionStorage),
                "chrome" => JsValue::HostObject(HostKind::Chrome),
                _ => Scope::get(&self.global, prop).unwrap_or(JsValue::Undefined),
            },
            HostKind::Document => match prop {
                "title" => JsValue::String(self.host.doc.title()),
                "URL" | "documentURI" => JsValue::String(self.host.url.clone()),
                "location" => JsValue::HostObject(HostKind::Location),
                "domain" => {
                    let d = Url::parse(self.host.url)
                        .ok()
                        .and_then(|u| u.host_str().map(|s| s.to_string()))
                        .unwrap_or_default();
                    JsValue::String(d)
                }
                "cookie" => JsValue::String(self.host.cookies_header.clone()),
                "readyState" => JsValue::String("complete".into()),
                "body" => self
                    .host
                    .doc
                    .body()
                    .map(JsValue::DomNode)
                    .unwrap_or(JsValue::Null),
                "head" => self
                    .host
                    .doc
                    .head()
                    .map(JsValue::DomNode)
                    .unwrap_or(JsValue::Null),
                "documentElement" => self
                    .host
                    .doc
                    .document_element()
                    .map(JsValue::DomNode)
                    .unwrap_or(JsValue::Null),
                "links" => {
                    let links: Vec<JsValue> = self
                        .host
                        .doc
                        .descendants(self.host.doc.root())
                        .filter(|&id| {
                            self.host.doc.node(id).tag == sym::A
                                && self.host.doc.has_attr(id, sym::HREF)
                        })
                        .map(JsValue::DomNode)
                        .collect();
                    JsValue::Array(Rc::new(RefCell::new(links)))
                }
                _ => JsValue::Undefined,
            },
            HostKind::Navigator => match prop {
                "userAgent" => JsValue::String(self.host.profile.user_agent.clone()),
                "platform" => JsValue::String(self.host.profile.platform.clone()),
                "vendor" => JsValue::String(self.host.profile.vendor.clone()),
                "language" => JsValue::String(self.host.profile.locale.clone()),
                "languages" => JsValue::Array(Rc::new(RefCell::new(vec![
                    JsValue::String(self.host.profile.locale.clone()),
                    JsValue::String("en".into()),
                ]))),
                "hardwareConcurrency" => JsValue::Number(self.host.profile.hardware_concurrency as f64),
                "deviceMemory" => JsValue::Number(self.host.profile.device_memory as f64),
                "webdriver" => JsValue::Bool(false),
                "cookieEnabled" | "onLine" => JsValue::Bool(true),
                "maxTouchPoints" => JsValue::Number(if self.host.profile.viewport.has_touch { 5.0 } else { 0.0 }),
                _ => JsValue::Undefined,
            },
            HostKind::Location => {
                let parsed = Url::parse(self.host.url).ok();
                match prop {
                    "href" => JsValue::String(self.host.url.clone()),
                    "protocol" => JsValue::String(
                        parsed
                            .as_ref()
                            .map(|u| format!("{}:", u.scheme()))
                            .unwrap_or_default(),
                    ),
                    "hostname" => JsValue::String(
                        parsed
                            .as_ref()
                            .and_then(|u| u.host_str().map(|s| s.to_string()))
                            .unwrap_or_default(),
                    ),
                    "host" => JsValue::String(
                        parsed
                            .as_ref()
                            .map(|u| match u.port() {
                                Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
                                None => u.host_str().unwrap_or("").to_string(),
                            })
                            .unwrap_or_default(),
                    ),
                    "pathname" => JsValue::String(
                        parsed
                            .as_ref()
                            .map(|u| u.path().to_string())
                            .unwrap_or_else(|| "/".into()),
                    ),
                    "search" => JsValue::String(
                        parsed
                            .as_ref()
                            .and_then(|u| u.query().map(|q| format!("?{q}")))
                            .unwrap_or_default(),
                    ),
                    "hash" => JsValue::String(
                        parsed
                            .as_ref()
                            .and_then(|u| u.fragment().map(|f| format!("#{f}")))
                            .unwrap_or_default(),
                    ),
                    "origin" => JsValue::String(
                        parsed
                            .as_ref()
                            .map(|u| u.origin().ascii_serialization())
                            .unwrap_or_default(),
                    ),
                    _ => JsValue::Undefined,
                }
            }
            HostKind::Screen => match prop {
                "width" | "availWidth" => JsValue::Number(self.host.profile.viewport.width as f64),
                "height" | "availHeight" => JsValue::Number(self.host.profile.viewport.height as f64),
                "colorDepth" | "pixelDepth" => JsValue::Number(24.0),
                _ => JsValue::Undefined,
            },
            HostKind::LocalStorage => {
                if prop == "length" {
                    JsValue::Number(self.host.local_storage.len() as f64)
                } else {
                    self.host
                        .local_storage
                        .get(prop)
                        .map(|s| JsValue::String(s.clone()))
                        .unwrap_or(JsValue::Undefined)
                }
            }
            HostKind::SessionStorage => {
                if prop == "length" {
                    JsValue::Number(self.host.session_storage.len() as f64)
                } else {
                    self.host
                        .session_storage
                        .get(prop)
                        .map(|s| JsValue::String(s.clone()))
                        .unwrap_or(JsValue::Undefined)
                }
            }
            HostKind::Math => match prop {
                "PI" => JsValue::Number(std::f64::consts::PI),
                "E" => JsValue::Number(std::f64::consts::E),
                _ => JsValue::Undefined,
            },
            HostKind::Chrome => match prop {
                "runtime" | "app" => JsValue::Object(Rc::new(RefCell::new(HashMap::new()))),
                _ => JsValue::Undefined,
            },
            _ => JsValue::Undefined,
        })
    }

    fn call_value(&mut self, func: &JsValue, args: Vec<JsValue>) -> Result<JsValue> {
        self.call_value_with_this(func, None, args)
    }

    fn call_value_with_this(
        &mut self,
        func: &JsValue,
        this_val: Option<JsValue>,
        args: Vec<JsValue>,
    ) -> Result<JsValue> {
        match func {
            JsValue::Function(f) => {
                // Keep recursion safely bounded even on small 2 MB worker stacks in debug builds
                if self.call_depth >= 48 {
                    return Err(NeroError::JavaScript(
                        "RangeError: Maximum call stack size exceeded".into(),
                    ));
                }
                self.call_depth += 1;
                let fn_scope = Scope::new(Some(Rc::clone(&f.env)));
                if let Some(tv) = this_val {
                    Scope::define(&fn_scope, "this", tv);
                }
                for (i, p) in f.params.iter().enumerate() {
                    let v = args.get(i).cloned().unwrap_or(JsValue::Undefined);
                    Scope::define(&fn_scope, p, v);
                }
                hoist_functions(&f.body, &fn_scope);
                let mut ret = Ok(JsValue::Undefined);
                for stmt in &f.body {
                    match self.exec_stmt(stmt, &fn_scope) {
                        Ok((_, Flow::None)) => {}
                        Ok((_, Flow::Return(v))) => {
                            ret = Ok(v);
                            break;
                        }
                        Ok((_, Flow::Throw(e))) => {
                            ret = Err(NeroError::JavaScript(e.to_js_string()));
                            break;
                        }
                        Ok(_) => break,
                        Err(e) => {
                            ret = Err(e);
                            break;
                        }
                    }
                }
                self.call_depth -= 1;
                ret
            }
            JsValue::NativeFn(name) => self.call_native_global(name, args),
            _ => Err(NeroError::JavaScript("value is not a function".into())),
        }
    }

    fn call_native_global(&mut self, name: &str, args: Vec<JsValue>) -> Result<JsValue> {
        let a0 = args.first().cloned().unwrap_or(JsValue::Undefined);
        Ok(match name {
            "parseInt" => {
                let s = a0.to_js_string();
                let radix = args
                    .get(1)
                    .map(|v| v.to_number() as u32)
                    .filter(|&r| (2..=36).contains(&r))
                    .unwrap_or(10);
                let trimmed = s.trim();
                let digits: String = trimmed
                    .chars()
                    .enumerate()
                    .take_while(|(i, c)| c.is_digit(radix) || (*i == 0 && (*c == '-' || *c == '+')))
                    .map(|(_, c)| c)
                    .collect();
                let n = i64::from_str_radix(&digits, radix)
                    .map(|x| x as f64)
                    .unwrap_or(f64::NAN);
                JsValue::Number(n)
            }
            "parseFloat" => JsValue::Number(a0.to_number()),
            "isNaN" => JsValue::Bool(a0.to_number().is_nan()),
            "isFinite" => JsValue::Bool(a0.to_number().is_finite()),
            "Number" => JsValue::Number(a0.to_number()),
            "String" => JsValue::String(a0.to_js_string()),
            "Boolean" => JsValue::Bool(a0.is_truthy()),
            "encodeURIComponent" => JsValue::String(
                percent_encoding::utf8_percent_encode(
                    &a0.to_js_string(),
                    percent_encoding::NON_ALPHANUMERIC,
                )
                .to_string(),
            ),
            "decodeURIComponent" => JsValue::String(
                percent_encoding::percent_decode_str(&a0.to_js_string())
                    .decode_utf8_lossy()
                    .into_owned(),
            ),
            "btoa" => JsValue::String(
                base64::engine::general_purpose::STANDARD.encode(a0.to_js_string().as_bytes()),
            ),
            "atob" => {
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(a0.to_js_string().as_bytes())
                    .unwrap_or_default();
                JsValue::String(String::from_utf8_lossy(&decoded).into_owned())
            }
            "setTimeout" => {
                // Immediately execute 0ms / microtask callback safely if it's a function
                if let Some(cb @ JsValue::Function(_)) = args.first() {
                    let _ = self.call_value(cb, Vec::new());
                }
                JsValue::Number(1.0)
            }
            "clearTimeout" => JsValue::Undefined,
            "getComputedStyle" => {
                if let JsValue::DomNode(id) = a0 {
                    let styles = StyleEngine::compute(self.host.doc, &[], self.host.profile.viewport);
                    let mut m = HashMap::new();
                    if let Some(st) = styles.get(id) {
                        for (k, v) in st.to_cdp_properties() {
                            m.insert(camel_case(&k), JsValue::String(v.clone()));
                            m.insert(k, JsValue::String(v));
                        }
                    }
                    JsValue::Object(Rc::new(RefCell::new(m)))
                } else {
                    JsValue::Object(Rc::new(RefCell::new(HashMap::new())))
                }
            }
            _ => JsValue::Undefined,
        })
    }

    fn call_method(&mut self, recv: &JsValue, method: &str, args: Vec<JsValue>) -> Result<JsValue> {
        // User-defined method stored on an Object (with proper `this` binding!)
        if let JsValue::Object(map) = recv {
            if let Some(f) = map.borrow().get(method).cloned() {
                return self.call_value_with_this(&f, Some(recv.clone()), args);
            }
        }

        match recv {
            JsValue::String(s) => self.call_string_method(s, method, args),
            JsValue::Array(arr) => self.call_array_method(arr, method, args),
            JsValue::Map(m) => self.call_map_method(m, method, args),
            JsValue::Set(s) => self.call_set_method(s, method, args),
            JsValue::UrlSearchParams(p) => self.call_url_search_params_method(p, method, args),
            JsValue::Promise(inner) => {
                if method == "then" {
                    if let Some(cb) = args.first() {
                        let next = self.call_value(cb, vec![(**inner).clone()])?;
                        return Ok(JsValue::Promise(Box::new(next)));
                    }
                }
                Ok(recv.clone())
            }
            JsValue::DomNode(id) => self.call_dom_method(*id, method, args),
            JsValue::HostObject(kind) => self.call_host_method(kind, method, args),
            _ => Ok(JsValue::Undefined),
        }
    }

    fn call_map_method(
        &mut self,
        m: &Rc<RefCell<HashMap<String, JsValue>>>,
        method: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue> {
        let k = args.first().map(|v| v.to_js_string()).unwrap_or_default();
        match method {
            "get" => Ok(m.borrow().get(&k).cloned().unwrap_or(JsValue::Undefined)),
            "has" => Ok(JsValue::Bool(m.borrow().contains_key(&k))),
            "set" => {
                let v = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                m.borrow_mut().insert(k, v);
                Ok(JsValue::Map(Rc::clone(m)))
            }
            "delete" => Ok(JsValue::Bool(m.borrow_mut().remove(&k).is_some())),
            "clear" => {
                m.borrow_mut().clear();
                Ok(JsValue::Undefined)
            }
            "keys" => {
                let keys: Vec<JsValue> = m.borrow().keys().map(|x| JsValue::String(x.clone())).collect();
                Ok(JsValue::Array(Rc::new(RefCell::new(keys))))
            }
            "values" => {
                let vals: Vec<JsValue> = m.borrow().values().cloned().collect();
                Ok(JsValue::Array(Rc::new(RefCell::new(vals))))
            }
            "entries" => {
                let pairs: Vec<JsValue> = m
                    .borrow()
                    .iter()
                    .map(|(k, v)| JsValue::Array(Rc::new(RefCell::new(vec![JsValue::String(k.clone()), v.clone()]))))
                    .collect();
                Ok(JsValue::Array(Rc::new(RefCell::new(pairs))))
            }
            "forEach" => {
                if let Some(cb) = args.first().cloned() {
                    let entries: Vec<(String, JsValue)> =
                        m.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                    for (k, v) in entries {
                        self.call_value(&cb, vec![v, JsValue::String(k), JsValue::Map(Rc::clone(m))])?;
                    }
                }
                Ok(JsValue::Undefined)
            }
            _ => Ok(JsValue::Undefined),
        }
    }

    fn call_set_method(
        &mut self,
        s: &Rc<RefCell<Vec<JsValue>>>,
        method: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue> {
        let val = args.first().cloned().unwrap_or(JsValue::Undefined);
        match method {
            "has" => Ok(JsValue::Bool(s.borrow().iter().any(|x| x.strict_eq(&val)))),
            "add" => {
                let mut g = s.borrow_mut();
                if !g.iter().any(|x| x.strict_eq(&val)) {
                    g.push(val);
                }
                Ok(JsValue::Set(Rc::clone(s)))
            }
            "delete" => {
                let mut g = s.borrow_mut();
                let before = g.len();
                g.retain(|x| !x.strict_eq(&val));
                Ok(JsValue::Bool(g.len() < before))
            }
            "clear" => {
                s.borrow_mut().clear();
                Ok(JsValue::Undefined)
            }
            "values" | "keys" => Ok(JsValue::Array(Rc::new(RefCell::new(s.borrow().clone())))),
            "entries" => {
                let pairs: Vec<JsValue> = s
                    .borrow()
                    .iter()
                    .map(|v| JsValue::Array(Rc::new(RefCell::new(vec![v.clone(), v.clone()]))))
                    .collect();
                Ok(JsValue::Array(Rc::new(RefCell::new(pairs))))
            }
            "forEach" => {
                if let Some(cb) = args.first().cloned() {
                    let items = s.borrow().clone();
                    for v in items {
                        self.call_value(&cb, vec![v.clone(), v, JsValue::Set(Rc::clone(s))])?;
                    }
                }
                Ok(JsValue::Undefined)
            }
            _ => Ok(JsValue::Undefined),
        }
    }

    fn call_url_search_params_method(
        &self,
        params: &Rc<RefCell<Vec<(String, String)>>>,
        method: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue> {
        let k = args.first().map(|v| v.to_js_string()).unwrap_or_default();
        Ok(match method {
            "get" => params
                .borrow()
                .iter()
                .find(|(pk, _)| pk == &k)
                .map(|(_, pv)| JsValue::String(pv.clone()))
                .unwrap_or(JsValue::Null),
            "getAll" => {
                let vals: Vec<JsValue> = params
                    .borrow()
                    .iter()
                    .filter(|(pk, _)| pk == &k)
                    .map(|(_, pv)| JsValue::String(pv.clone()))
                    .collect();
                JsValue::Array(Rc::new(RefCell::new(vals)))
            }
            "has" => JsValue::Bool(params.borrow().iter().any(|(pk, _)| pk == &k)),
            "set" => {
                let val = args.get(1).map(|v| v.to_js_string()).unwrap_or_default();
                let mut g = params.borrow_mut();
                let mut replaced = false;
                g.retain_mut(|(pk, pv)| {
                    if pk == &k {
                        if !replaced {
                            *pv = val.clone();
                            replaced = true;
                            true
                        } else {
                            false
                        }
                    } else {
                        true
                    }
                });
                if !replaced {
                    g.push((k, val));
                }
                JsValue::Undefined
            }
            "append" => {
                let val = args.get(1).map(|v| v.to_js_string()).unwrap_or_default();
                params.borrow_mut().push((k, val));
                JsValue::Undefined
            }
            "delete" => {
                params.borrow_mut().retain(|(pk, _)| pk != &k);
                JsValue::Undefined
            }
            "toString" => JsValue::UrlSearchParams(Rc::clone(params)).to_js_string().into_js_string(),
            "keys" => {
                let ks: Vec<JsValue> = params.borrow().iter().map(|(pk, _)| JsValue::String(pk.clone())).collect();
                JsValue::Array(Rc::new(RefCell::new(ks)))
            }
            "values" => {
                let vs: Vec<JsValue> = params.borrow().iter().map(|(_, pv)| JsValue::String(pv.clone())).collect();
                JsValue::Array(Rc::new(RefCell::new(vs)))
            }
            "entries" => {
                let es: Vec<JsValue> = params
                    .borrow()
                    .iter()
                    .map(|(pk, pv)| {
                        JsValue::Array(Rc::new(RefCell::new(vec![
                            JsValue::String(pk.clone()),
                            JsValue::String(pv.clone()),
                        ])))
                    })
                    .collect();
                JsValue::Array(Rc::new(RefCell::new(es)))
            }
            _ => JsValue::Undefined,
        })
    }

    fn call_string_method(&self, s: &str, method: &str, args: Vec<JsValue>) -> Result<JsValue> {
        let a0 = args.first().map(|v| v.to_js_string()).unwrap_or_default();
        Ok(match method {
            "trim" => JsValue::String(s.trim().into()),
            "trimStart" | "trimLeft" => JsValue::String(s.trim_start().into()),
            "trimEnd" | "trimRight" => JsValue::String(s.trim_end().into()),
            "toLowerCase" => JsValue::String(s.to_lowercase()),
            "toUpperCase" => JsValue::String(s.to_uppercase()),
            "includes" => JsValue::Bool(s.contains(&a0)),
            "startsWith" => JsValue::Bool(s.starts_with(&a0)),
            "endsWith" => JsValue::Bool(s.ends_with(&a0)),
            "indexOf" => {
                let from_utf16 = args
                    .get(1)
                    .map(|v| (v.to_number().max(0.0)) as usize)
                    .unwrap_or(0);
                let byte_start = utf16_offset_to_byte(s, from_utf16);
                let pos = s[byte_start..]
                    .find(&a0)
                    .map(|rel| s[..byte_start + rel].encode_utf16().count() as f64)
                    .unwrap_or(-1.0);
                JsValue::Number(pos)
            }
            "lastIndexOf" => {
                let pos = s
                    .rfind(&a0)
                    .map(|byte_idx| s[..byte_idx].encode_utf16().count() as f64)
                    .unwrap_or(-1.0);
                JsValue::Number(pos)
            }
            "charAt" => {
                let idx = args.first().map(|v| v.to_number() as usize).unwrap_or(0);
                JsValue::String(s.chars().nth(idx).map(|c| c.to_string()).unwrap_or_default())
            }
            "charCodeAt" => {
                let idx = args.first().map(|v| v.to_number() as usize).unwrap_or(0);
                let n = s
                    .encode_utf16()
                    .nth(idx)
                    .map(|u| u as f64)
                    .unwrap_or(f64::NAN);
                JsValue::Number(n)
            }
            "at" => {
                let chars: Vec<char> = s.chars().collect();
                let len = chars.len() as isize;
                let mut idx = args.first().map(|v| v.to_number() as isize).unwrap_or(0);
                if idx < 0 {
                    idx += len;
                }
                if idx >= 0 && (idx as usize) < chars.len() {
                    JsValue::String(chars[idx as usize].to_string())
                } else {
                    JsValue::Undefined
                }
            }
            "padStart" | "padEnd" => {
                let target_len = args.first().map(|v| v.to_number().max(0.0) as usize).unwrap_or(0).min(10_000);
                let cur_len = s.encode_utf16().count();
                if target_len <= cur_len {
                    JsValue::String(s.to_string())
                } else {
                    let fill_str = args
                        .get(1)
                        .map(|v| v.to_js_string())
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| " ".into());
                    let need = target_len - cur_len;
                    let pad: String = fill_str.chars().cycle().take(need).collect();
                    if method == "padStart" {
                        JsValue::String(format!("{pad}{s}"))
                    } else {
                        JsValue::String(format!("{s}{pad}"))
                    }
                }
            }
            "repeat" => {
                let n = args.first().map(|v| v.to_number().max(0.0) as usize).unwrap_or(0).min(10_000);
                JsValue::String(s.repeat(n))
            }
            "split" => {
                let parts: Vec<JsValue> = if a0.is_empty() {
                    s.chars().map(|c| JsValue::String(c.to_string())).collect()
                } else {
                    s.split(&a0).map(|p| JsValue::String(p.into())).collect()
                };
                JsValue::Array(Rc::new(RefCell::new(parts)))
            }
            "replace" => {
                let rep = args.get(1).map(|v| v.to_js_string()).unwrap_or_default();
                JsValue::String(s.replacen(&a0, &rep, 1))
            }
            "replaceAll" => {
                let rep = args.get(1).map(|v| v.to_js_string()).unwrap_or_default();
                JsValue::String(s.replace(&a0, &rep))
            }
            "slice" | "substring" => {
                let chars: Vec<char> = s.chars().collect();
                let len = chars.len() as isize;
                let mut start = args.first().map(|v| v.to_number() as isize).unwrap_or(0);
                let mut end = args.get(1).map(|v| v.to_number() as isize).unwrap_or(len);
                if start < 0 { start = (len + start).max(0); }
                if end < 0 { end = (len + end).max(0); }
                let st = (start as usize).min(chars.len());
                let en = (end as usize).min(chars.len());
                if st >= en {
                    JsValue::String(String::new())
                } else {
                    JsValue::String(chars[st..en].iter().collect())
                }
            }
            _ => JsValue::Undefined,
        })
    }

    fn call_array_method(
        &mut self,
        arr: &Rc<RefCell<Vec<JsValue>>>,
        method: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue> {
        match method {
            "push" => {
                let mut a = arr.borrow_mut();
                for v in args {
                    a.push(v);
                }
                Ok(JsValue::Number(a.len() as f64))
            }
            "pop" => Ok(arr.borrow_mut().pop().unwrap_or(JsValue::Undefined)),
            "shift" => {
                let mut a = arr.borrow_mut();
                Ok(if a.is_empty() { JsValue::Undefined } else { a.remove(0) })
            }
            "join" => {
                let sep = args.first().map(|v| v.to_js_string()).unwrap_or_else(|| ",".into());
                let joined = arr
                    .borrow()
                    .iter()
                    .map(|v| v.to_js_string())
                    .collect::<Vec<_>>()
                    .join(&sep);
                Ok(JsValue::String(joined))
            }
            "includes" => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                Ok(JsValue::Bool(arr.borrow().iter().any(|x| x.strict_eq(&target))))
            }
            "indexOf" => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                let pos = arr
                    .borrow()
                    .iter()
                    .position(|x| x.strict_eq(&target))
                    .map(|i| i as f64)
                    .unwrap_or(-1.0);
                Ok(JsValue::Number(pos))
            }
            "slice" => {
                let a = arr.borrow();
                let len = a.len() as isize;
                let mut start = args.first().map(|v| v.to_number() as isize).unwrap_or(0);
                let mut end = args.get(1).map(|v| v.to_number() as isize).unwrap_or(len);
                if start < 0 { start = (len + start).max(0); }
                if end < 0 { end = (len + end).max(0); }
                let st = (start as usize).min(a.len());
                let en = (end as usize).min(a.len());
                let out = if st >= en { Vec::new() } else { a[st..en].to_vec() };
                Ok(JsValue::Array(Rc::new(RefCell::new(out))))
            }
            "map" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                let mut out = Vec::with_capacity(items.len());
                for (i, item) in items.into_iter().enumerate() {
                    out.push(self.call_value(&cb, vec![item, JsValue::Number(i as f64)])?);
                }
                Ok(JsValue::Array(Rc::new(RefCell::new(out))))
            }
            "filter" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                let mut out = Vec::new();
                for (i, item) in items.into_iter().enumerate() {
                    if self
                        .call_value(&cb, vec![item.clone(), JsValue::Number(i as f64)])?
                        .is_truthy()
                    {
                        out.push(item);
                    }
                }
                Ok(JsValue::Array(Rc::new(RefCell::new(out))))
            }
            "forEach" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                for (i, item) in items.into_iter().enumerate() {
                    self.call_value(&cb, vec![item, JsValue::Number(i as f64)])?;
                }
                Ok(JsValue::Undefined)
            }
            "find" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                for (i, item) in items.into_iter().enumerate() {
                    if self
                        .call_value(&cb, vec![item.clone(), JsValue::Number(i as f64)])?
                        .is_truthy()
                    {
                        return Ok(item);
                    }
                }
                Ok(JsValue::Undefined)
            }
            "some" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                for (i, item) in items.into_iter().enumerate() {
                    if self
                        .call_value(&cb, vec![item, JsValue::Number(i as f64)])?
                        .is_truthy()
                    {
                        return Ok(JsValue::Bool(true));
                    }
                }
                Ok(JsValue::Bool(false))
            }
            "every" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                for (i, item) in items.into_iter().enumerate() {
                    if !self
                        .call_value(&cb, vec![item, JsValue::Number(i as f64)])?
                        .is_truthy()
                    {
                        return Ok(JsValue::Bool(false));
                    }
                }
                Ok(JsValue::Bool(true))
            }
            "reduce" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                let mut iter = items.into_iter().enumerate();
                let mut acc = if let Some(init) = args.get(1) {
                    init.clone()
                } else if let Some((_, first)) = iter.next() {
                    first
                } else {
                    return Ok(JsValue::Undefined);
                };
                for (i, item) in iter {
                    acc = self.call_value(&cb, vec![acc, item, JsValue::Number(i as f64)])?;
                }
                Ok(acc)
            }
            "reverse" => {
                arr.borrow_mut().reverse();
                Ok(JsValue::Array(Rc::clone(arr)))
            }
            "unshift" => {
                let mut a = arr.borrow_mut();
                for (i, v) in args.into_iter().enumerate() {
                    a.insert(i, v);
                }
                Ok(JsValue::Number(a.len() as f64))
            }
            "concat" => {
                let mut out = arr.borrow().clone();
                for v in args {
                    match v {
                        JsValue::Array(other) => out.extend(other.borrow().iter().cloned()),
                        other => out.push(other),
                    }
                }
                Ok(JsValue::Array(Rc::new(RefCell::new(out))))
            }
            "findIndex" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                for (i, item) in items.into_iter().enumerate() {
                    if self
                        .call_value(&cb, vec![item, JsValue::Number(i as f64)])?
                        .is_truthy()
                    {
                        return Ok(JsValue::Number(i as f64));
                    }
                }
                Ok(JsValue::Number(-1.0))
            }
            "flat" => {
                let depth = args.first().map(|v| v.to_number().max(0.0) as usize).unwrap_or(1).min(16);
                let mut out = Vec::new();
                flatten_js_array(&arr.borrow(), depth, &mut out);
                Ok(JsValue::Array(Rc::new(RefCell::new(out))))
            }
            "flatMap" => {
                let cb = args.first().cloned().unwrap_or(JsValue::Undefined);
                let items = arr.borrow().clone();
                let mut out = Vec::new();
                for (i, item) in items.into_iter().enumerate() {
                    let mapped = self.call_value(&cb, vec![item, JsValue::Number(i as f64)])?;
                    match mapped {
                        JsValue::Array(sub) => out.extend(sub.borrow().iter().cloned()),
                        other => out.push(other),
                    }
                }
                Ok(JsValue::Array(Rc::new(RefCell::new(out))))
            }
            "splice" => {
                let mut a = arr.borrow_mut();
                let len = a.len() as isize;
                let mut start = args.first().map(|v| v.to_number() as isize).unwrap_or(0);
                if start < 0 {
                    start = (len + start).max(0);
                }
                let st = (start as usize).min(a.len());
                let del_cnt = args
                    .get(1)
                    .map(|v| v.to_number().max(0.0) as usize)
                    .unwrap_or(a.len() - st)
                    .min(a.len() - st);
                let removed: Vec<JsValue> = a.splice(st..st + del_cnt, args.into_iter().skip(2)).collect();
                Ok(JsValue::Array(Rc::new(RefCell::new(removed))))
            }
            "sort" => {
                if let Some(cmp @ JsValue::Function(_)) = args.first().cloned() {
                    let mut items = arr.borrow().clone();
                    let n = items.len();
                    for i in 1..n {
                        let mut j = i;
                        while j > 0 {
                            let res = self.call_value(&cmp, vec![items[j - 1].clone(), items[j].clone()])?;
                            if res.to_number() > 0.0 {
                                items.swap(j - 1, j);
                                j -= 1;
                            } else {
                                break;
                            }
                        }
                    }
                    *arr.borrow_mut() = items;
                } else {
                    arr.borrow_mut().sort_by_key(|v| v.to_js_string());
                }
                Ok(JsValue::Array(Rc::clone(arr)))
            }
            "at" => {
                let a = arr.borrow();
                let len = a.len() as isize;
                let mut idx = args.first().map(|v| v.to_number() as isize).unwrap_or(0);
                if idx < 0 {
                    idx += len;
                }
                if idx >= 0 && (idx as usize) < a.len() {
                    Ok(a[idx as usize].clone())
                } else {
                    Ok(JsValue::Undefined)
                }
            }
            "fill" => {
                let val = args.first().cloned().unwrap_or(JsValue::Undefined);
                let mut a = arr.borrow_mut();
                let len = a.len() as isize;
                let mut start = args.get(1).map(|v| v.to_number() as isize).unwrap_or(0);
                let mut end = args.get(2).map(|v| v.to_number() as isize).unwrap_or(len);
                if start < 0 { start = (len + start).max(0); }
                if end < 0 { end = (len + end).max(0); }
                let st = (start as usize).min(a.len());
                let en = (end as usize).min(a.len());
                for item in &mut a[st..en] {
                    *item = val.clone();
                }
                Ok(JsValue::Array(Rc::clone(arr)))
            }
            _ => Ok(JsValue::Undefined),
        }
    }

    fn call_dom_method(&mut self, id: NodeId, method: &str, args: Vec<JsValue>) -> Result<JsValue> {
        let a0 = args.first().map(|v| v.to_js_string()).unwrap_or_default();
        Ok(match method {
            "getAttribute" => self
                .host
                .doc
                .get_attr_str(id, &a0)
                .map(|s| JsValue::String(s.into()))
                .unwrap_or(JsValue::Null),
            "setAttribute" => {
                let val = args.get(1).map(|v| v.to_js_string()).unwrap_or_default();
                self.host.doc.set_attr(id, intern_lower(&a0), &val);
                JsValue::Undefined
            }
            "removeAttribute" => {
                self.host.doc.remove_attr(id, intern_lower(&a0));
                JsValue::Undefined
            }
            "hasAttribute" => JsValue::Bool(self.host.doc.has_attr(id, intern_lower(&a0))),
            "appendChild" => {
                if let Some(JsValue::DomNode(child)) = args.first() {
                    self.host.doc.append_child(id, *child);
                    JsValue::DomNode(*child)
                } else {
                    JsValue::Undefined
                }
            }
            "removeChild" => {
                if let Some(JsValue::DomNode(child)) = args.first() {
                    self.host.doc.detach_node(*child);
                    JsValue::DomNode(*child)
                } else {
                    JsValue::Undefined
                }
            }
            "remove" => {
                self.host.doc.detach_node(id);
                JsValue::Undefined
            }
            "querySelector" => query_selector(self.host.doc, id, &a0)
                .ok()
                .flatten()
                .map(JsValue::DomNode)
                .unwrap_or(JsValue::Null),
            "querySelectorAll" => {
                let found: Vec<JsValue> = query_selector_all(self.host.doc, id, &a0)
                    .unwrap_or_default()
                    .into_iter()
                    .map(JsValue::DomNode)
                    .collect();
                JsValue::Array(Rc::new(RefCell::new(found)))
            }
            "matches" => JsValue::Bool(matches_selector(self.host.doc, id, &a0).unwrap_or(false)),
            "closest" => {
                if matches_selector(self.host.doc, id, &a0).unwrap_or(false) {
                    JsValue::DomNode(id)
                } else {
                    let mut hit = None;
                    for anc in self.host.doc.ancestors(id) {
                        if self.host.doc.node(anc).kind == NodeKind::Element
                            && matches_selector(self.host.doc, anc, &a0).unwrap_or(false)
                        {
                            hit = Some(anc);
                            break;
                        }
                    }
                    hit.map(JsValue::DomNode).unwrap_or(JsValue::Null)
                }
            }
            "contains" => {
                if let Some(JsValue::DomNode(other)) = args.first() {
                    JsValue::Bool(*other == id || self.host.doc.ancestors(*other).any(|a| a == id))
                } else {
                    JsValue::Bool(false)
                }
            }
            "insertAdjacentHTML" => {
                let html = args.get(1).map(|v| v.to_js_string()).unwrap_or_default();
                self.host.doc.insert_adjacent_html(id, &a0, &html);
                JsValue::Undefined
            }
            "getElementsByTagName" => {
                let tag = intern_lower(&a0);
                let found: Vec<JsValue> = self
                    .host
                    .doc
                    .descendants(id)
                    .filter(|&d| {
                        self.host.doc.node(d).kind == NodeKind::Element
                            && (a0 == "*" || self.host.doc.node(d).tag == tag)
                    })
                    .map(JsValue::DomNode)
                    .collect();
                JsValue::Array(Rc::new(RefCell::new(found)))
            }
            "getElementsByClassName" => {
                let found: Vec<JsValue> = self
                    .host
                    .doc
                    .descendants(id)
                    .filter(|&d| {
                        self.host.doc.node(d).kind == NodeKind::Element
                            && self.host.doc.has_class(d, &a0)
                    })
                    .map(JsValue::DomNode)
                    .collect();
                JsValue::Array(Rc::new(RefCell::new(found)))
            }
            "focus" => {
                self.host.doc.focus(id);
                JsValue::Undefined
            }
            "addEventListener" => {
                if let Some(cb) = args.get(1) {
                    self.listeners
                        .entry((id.0, a0))
                        .or_default()
                        .push(cb.clone());
                }
                JsValue::Undefined
            }
            "dispatchEvent" => {
                let ev_type = if let Some(JsValue::Object(o)) = args.first() {
                    o.borrow()
                        .get("type")
                        .map(|v| v.to_js_string())
                        .unwrap_or(a0)
                } else {
                    a0
                };
                self.fire_listeners(id.0, &ev_type)?;
                JsValue::Bool(true)
            }
            "click" => {
                if self.host.doc.node(id).tag == sym::INPUT {
                    let ty = self.host.doc.get_attr(id, sym::TYPE).unwrap_or("");
                    if ty.eq_ignore_ascii_case("checkbox") {
                        let cur = self.host.doc.is_checked(id);
                        self.host.doc.set_checked(id, !cur);
                    } else if ty.eq_ignore_ascii_case("radio") {
                        self.host.doc.select_radio(id);
                    }
                }
                if let Some(onclick) = self.host.doc.get_attr_str(id, "onclick").map(|s| s.to_string()) {
                    if let Ok(stmts) = parse_program(&onclick) {
                        let s = Rc::clone(&self.global);
                        for st in &stmts {
                            let _ = self.exec_stmt(st, &s);
                        }
                    }
                }
                self.fire_listeners(id.0, "click")?;
                JsValue::Undefined
            }
            "getBoundingClientRect" => {
                let styles = StyleEngine::compute(self.host.doc, &[], self.host.profile.viewport);
                let layout = LayoutTree::compute(self.host.doc, &styles, self.host.profile.viewport);
                let r = layout.get(id).map(|b| b.rect).unwrap_or_default();
                let mut m = HashMap::new();
                m.insert("x".into(), JsValue::Number(r.x as f64));
                m.insert("y".into(), JsValue::Number(r.y as f64));
                m.insert("left".into(), JsValue::Number(r.x as f64));
                m.insert("top".into(), JsValue::Number(r.y as f64));
                m.insert("width".into(), JsValue::Number(r.width as f64));
                m.insert("height".into(), JsValue::Number(r.height as f64));
                m.insert("right".into(), JsValue::Number((r.x + r.width) as f64));
                m.insert("bottom".into(), JsValue::Number((r.y + r.height) as f64));
                JsValue::Object(Rc::new(RefCell::new(m)))
            }
            _ => JsValue::Undefined,
        })
    }

    fn call_host_method(&mut self, kind: &HostKind, method: &str, args: Vec<JsValue>) -> Result<JsValue> {
        let a0 = args.first().map(|v| v.to_js_string()).unwrap_or_default();
        Ok(match kind {
            HostKind::Document => match method {
                "getElementById" => self
                    .host
                    .doc
                    .get_element_by_id(&a0)
                    .map(JsValue::DomNode)
                    .unwrap_or(JsValue::Null),
                "querySelector" => query_selector(self.host.doc, self.host.doc.root(), &a0)
                    .ok()
                    .flatten()
                    .map(JsValue::DomNode)
                    .unwrap_or(JsValue::Null),
                "querySelectorAll" => {
                    let found: Vec<JsValue> =
                        query_selector_all(self.host.doc, self.host.doc.root(), &a0)
                            .unwrap_or_default()
                            .into_iter()
                            .map(JsValue::DomNode)
                            .collect();
                    JsValue::Array(Rc::new(RefCell::new(found)))
                }
                "getElementsByTagName" => {
                    let tag = intern_lower(&a0);
                    let found: Vec<JsValue> = self
                        .host
                        .doc
                        .descendants(self.host.doc.root())
                        .filter(|&id| {
                            self.host.doc.node(id).kind == NodeKind::Element
                                && (a0 == "*" || self.host.doc.node(id).tag == tag)
                        })
                        .map(JsValue::DomNode)
                        .collect();
                    JsValue::Array(Rc::new(RefCell::new(found)))
                }
                "getElementsByClassName" => {
                    let found: Vec<JsValue> = self
                        .host
                        .doc
                        .descendants(self.host.doc.root())
                        .filter(|&id| {
                            self.host.doc.node(id).kind == NodeKind::Element
                                && self.host.doc.has_class(id, &a0)
                        })
                        .map(JsValue::DomNode)
                        .collect();
                    JsValue::Array(Rc::new(RefCell::new(found)))
                }
                "createElement" => JsValue::DomNode(self.host.doc.create_element(intern_lower(&a0))),
                "createTextNode" => JsValue::DomNode(self.host.doc.create_text(&a0)),
                "write" => {
                    if let Some(body) = self.host.doc.body() {
                        let prev = self.host.doc.inner_html(body);
                        self.host.doc.set_inner_html(body, &format!("{prev}{a0}"));
                    }
                    JsValue::Undefined
                }
                _ => JsValue::Undefined,
            },
            HostKind::Console => {
                let text = args
                    .iter()
                    .map(|v| v.to_js_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                let level = match method {
                    "warn" => "warning",
                    "error" => "error",
                    "info" => "info",
                    "debug" => "debug",
                    _ => "log",
                };
                self.host.console.push(ConsoleEntry {
                    level: level.into(),
                    text,
                    timestamp_ms: now_ms(),
                });
                JsValue::Undefined
            }
            HostKind::LocalStorage => match method {
                "getItem" => self
                    .host
                    .local_storage
                    .get(&a0)
                    .map(|v| JsValue::String(v.clone()))
                    .unwrap_or(JsValue::Null),
                "setItem" => {
                    let val = args.get(1).map(|v| v.to_js_string()).unwrap_or_default();
                    self.host.local_storage.insert(a0, val);
                    JsValue::Undefined
                }
                "removeItem" => {
                    self.host.local_storage.remove(&a0);
                    JsValue::Undefined
                }
                "clear" => {
                    self.host.local_storage.clear();
                    JsValue::Undefined
                }
                _ => JsValue::Undefined,
            },
            HostKind::SessionStorage => match method {
                "getItem" => self
                    .host
                    .session_storage
                    .get(&a0)
                    .map(|v| JsValue::String(v.clone()))
                    .unwrap_or(JsValue::Null),
                "setItem" => {
                    let val = args.get(1).map(|v| v.to_js_string()).unwrap_or_default();
                    self.host.session_storage.insert(a0, val);
                    JsValue::Undefined
                }
                "removeItem" => {
                    self.host.session_storage.remove(&a0);
                    JsValue::Undefined
                }
                "clear" => {
                    self.host.session_storage.clear();
                    JsValue::Undefined
                }
                _ => JsValue::Undefined,
            },
            HostKind::Performance => match method {
                "now" => JsValue::Number(self.started_at.elapsed().as_secs_f64() * 1000.0),
                _ => JsValue::Undefined,
            },
            HostKind::Json => match method {
                "parse" => {
                    let v: serde_json::Value = serde_json::from_str(&a0)
                        .map_err(|e| NeroError::JavaScript(format!("JSON.parse: {e}")))?;
                    JsValue::from_json(v)
                }
                "stringify" => {
                    let v = args.first().cloned().unwrap_or(JsValue::Undefined);
                    JsValue::String(serde_json::to_string(&v.to_json()).unwrap_or_default())
                }
                _ => JsValue::Undefined,
            },
            HostKind::Math => {
                let n0 = args.first().map(|v| v.to_number()).unwrap_or(f64::NAN);
                match method {
                    "floor" => JsValue::Number(n0.floor()),
                    "ceil" => JsValue::Number(n0.ceil()),
                    "round" => JsValue::Number(n0.round()),
                    "abs" => JsValue::Number(n0.abs()),
                    "sqrt" => JsValue::Number(n0.sqrt()),
                    "pow" => {
                        let n1 = args.get(1).map(|v| v.to_number()).unwrap_or(1.0);
                        JsValue::Number(n0.powf(n1))
                    }
                    "min" => JsValue::Number(
                        args.iter()
                            .map(|v| v.to_number())
                            .fold(f64::INFINITY, f64::min),
                    ),
                    "max" => JsValue::Number(
                        args.iter()
                            .map(|v| v.to_number())
                            .fold(f64::NEG_INFINITY, f64::max),
                    ),
                    "random" => JsValue::Number(((now_ms() % 10_000) as f64) / 10_000.0),
                    _ => JsValue::Undefined,
                }
            }
            HostKind::ObjectCtor => match method {
                "assign" => {
                    if let Some(JsValue::Object(target)) = args.first() {
                        for src in args.iter().skip(1) {
                            if let JsValue::Object(sm) = src {
                                let mut tm = target.borrow_mut();
                                for (k, v) in sm.borrow().iter() {
                                    tm.insert(k.clone(), v.clone());
                                }
                            }
                        }
                        JsValue::Object(Rc::clone(target))
                    } else {
                        JsValue::Undefined
                    }
                }
                "keys" => {
                    if let Some(JsValue::Object(o)) = args.first() {
                        let keys: Vec<JsValue> = o
                            .borrow()
                            .keys()
                            .map(|k| JsValue::String(k.clone()))
                            .collect();
                        JsValue::Array(Rc::new(RefCell::new(keys)))
                    } else {
                        JsValue::Array(Rc::new(RefCell::new(Vec::new())))
                    }
                }
                "values" => {
                    if let Some(JsValue::Object(o)) = args.first() {
                        let vals: Vec<JsValue> = o.borrow().values().cloned().collect();
                        JsValue::Array(Rc::new(RefCell::new(vals)))
                    } else {
                        JsValue::Array(Rc::new(RefCell::new(Vec::new())))
                    }
                }
                "entries" => {
                    if let Some(JsValue::Object(o)) = args.first() {
                        let pairs: Vec<JsValue> = o
                            .borrow()
                            .iter()
                            .map(|(k, v)| {
                                JsValue::Array(Rc::new(RefCell::new(vec![
                                    JsValue::String(k.clone()),
                                    v.clone(),
                                ])))
                            })
                            .collect();
                        JsValue::Array(Rc::new(RefCell::new(pairs)))
                    } else {
                        JsValue::Array(Rc::new(RefCell::new(Vec::new())))
                    }
                }
                "fromEntries" => {
                    let mut map = HashMap::new();
                    if let Some(JsValue::Array(entries)) = args.first() {
                        for item in entries.borrow().iter() {
                            if let JsValue::Array(pair) = item {
                                let pb = pair.borrow();
                                if let Some(k) = pb.first() {
                                    let v = pb.get(1).cloned().unwrap_or(JsValue::Undefined);
                                    map.insert(k.to_js_string(), v);
                                }
                            }
                        }
                    }
                    JsValue::Object(Rc::new(RefCell::new(map)))
                }
                _ => JsValue::Undefined,
            },
            HostKind::ArrayCtor => match method {
                "isArray" => JsValue::Bool(matches!(args.first(), Some(JsValue::Array(_)))),
                "from" => match args.first() {
                    Some(JsValue::Array(a)) => JsValue::Array(Rc::new(RefCell::new(a.borrow().clone()))),
                    _ => JsValue::Array(Rc::new(RefCell::new(Vec::new()))),
                },
                _ => JsValue::Undefined,
            },
            HostKind::DateCtor => match method {
                "now" => JsValue::Number(now_ms() as f64),
                _ => JsValue::Undefined,
            },
            HostKind::PromiseCtor => match method {
                "resolve" => JsValue::Promise(Box::new(
                    args.first().cloned().unwrap_or(JsValue::Undefined),
                )),
                _ => JsValue::Undefined,
            },
            HostKind::ClassList(nid) => {
                let mut classes: Vec<String> = self
                    .host
                    .doc
                    .class_attr(*nid)
                    .unwrap_or("")
                    .split_ascii_whitespace()
                    .map(|s| s.to_string())
                    .collect();
                match method {
                    "contains" => JsValue::Bool(classes.iter().any(|c| c == &a0)),
                    "add" => {
                        if !a0.is_empty() && !classes.iter().any(|c| c == &a0) {
                            classes.push(a0);
                            self.host.doc.set_attr(*nid, sym::CLASS, &classes.join(" "));
                        }
                        JsValue::Undefined
                    }
                    "remove" => {
                        classes.retain(|c| c != &a0);
                        self.host.doc.set_attr(*nid, sym::CLASS, &classes.join(" "));
                        JsValue::Undefined
                    }
                    "toggle" => {
                        let added = if let Some(pos) = classes.iter().position(|c| c == &a0) {
                            classes.remove(pos);
                            false
                        } else {
                            classes.push(a0);
                            true
                        };
                        self.host.doc.set_attr(*nid, sym::CLASS, &classes.join(" "));
                        JsValue::Bool(added)
                    }
                    _ => JsValue::Undefined,
                }
            }
            HostKind::Location => match method {
                "assign" | "replace" => {
                    self.host.navigated_to = Some(a0.clone());
                    *self.host.url = a0;
                    JsValue::Undefined
                }
                _ => JsValue::Undefined,
            },
            HostKind::Window => {
                if let Some(f) = Scope::get(&self.global, method) {
                    return self.call_value(&f, args);
                }
                JsValue::Undefined
            }
            _ => JsValue::Undefined,
        })
    }

    fn fire_listeners(&mut self, node_id: u32, event_type: &str) -> Result<()> {
        let cbs = self
            .listeners
            .get(&(node_id, event_type.to_string()))
            .cloned()
            .unwrap_or_default();
        for cb in cbs {
            let mut ev = HashMap::new();
            ev.insert("type".into(), JsValue::String(event_type.into()));
            ev.insert("target".into(), JsValue::DomNode(NodeId(node_id)));
            self.call_value_with_this(
                &cb,
                Some(JsValue::DomNode(NodeId(node_id))),
                vec![JsValue::Object(Rc::new(RefCell::new(ev)))],
            )?;
        }
        Ok(())
    }
}

fn hoist_functions(stmts: &[Stmt], scope: &Rc<RefCell<Scope>>) {
    for s in stmts {
        if let Stmt::FnDecl { name, params, body } = s {
            let func = JsValue::Function(Rc::new(JsFunction {
                name: Some(name.clone()),
                params: params.clone(),
                body: body.clone(),
                env: Rc::clone(scope),
            }));
            Scope::define(scope, name, func);
        }
    }
}

fn add_values(l: JsValue, r: JsValue) -> JsValue {
    match (&l, &r) {
        (JsValue::String(_), _) | (_, JsValue::String(_)) => {
            JsValue::String(format!("{}{}", l.to_js_string(), r.to_js_string()))
        }
        _ => JsValue::Number(l.to_number() + r.to_number()),
    }
}

fn camel_case(s: &str) -> String {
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn utf16_offset_to_byte(s: &str, utf16_off: usize) -> usize {
    let mut u16_acc = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if u16_acc >= utf16_off {
            return byte_idx;
        }
        u16_acc += ch.len_utf16();
    }
    s.len()
}

fn flatten_js_array(items: &[JsValue], depth: usize, out: &mut Vec<JsValue>) {
    for item in items {
        if depth > 0 {
            if let JsValue::Array(sub) = item {
                flatten_js_array(&sub.borrow(), depth - 1, out);
                continue;
            }
        }
        out.push(item.clone());
    }
}

fn parse_url_search_params_init(init: Option<&JsValue>) -> Vec<(String, String)> {
    let Some(val) = init else {
        return Vec::new();
    };
    match val {
        JsValue::Object(o) => o
            .borrow()
            .iter()
            .map(|(k, v)| (k.clone(), v.to_js_string()))
            .collect(),
        JsValue::Array(arr) => arr
            .borrow()
            .iter()
            .filter_map(|item| {
                if let JsValue::Array(p) = item {
                    let pb = p.borrow();
                    if pb.len() >= 2 {
                        return Some((pb[0].to_js_string(), pb[1].to_js_string()));
                    }
                }
                None
            })
            .collect(),
        JsValue::UrlSearchParams(p) => p.borrow().clone(),
        other => {
            let s = other.to_js_string();
            let raw = s.strip_prefix('?').unwrap_or(&s);
            url::form_urlencoded::parse(raw.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        }
    }
}

trait IntoJsString {
    fn into_js_string(self) -> JsValue;
}

impl IntoJsString for String {
    fn into_js_string(self) -> JsValue {
        JsValue::String(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nero_dom::parse_html;

    #[test]
    fn executes_dom_mutations_and_chromium_bom() {
        let mut doc = parse_html(
            "<html><head><title>Test</title></head><body><ul id='list'><li>A</li><li>B</li></ul></body></html>",
        );
        let mut url = "https://example.com/app?x=1".to_string();
        let profile = BrowserProfile::default();
        let mut ls = HashMap::new();
        let mut ss = HashMap::new();
        let mut host = JsHostState {
            doc: &mut doc,
            url: &mut url,
            profile: &profile,
            local_storage: &mut ls,
            session_storage: &mut ss,
            cookies_header: String::new(),
            set_cookies: Vec::new(),
            console: Vec::new(),
            navigated_to: None,
        };

        let res = JsRuntime::evaluate(
            &mut host,
            r#"
            const li = document.createElement('li');
            li.textContent = 'C';
            document.getElementById('list').appendChild(li);
            localStorage.setItem('agent', 'nero');
            console.log('ua', navigator.userAgent);
            const items = document.querySelectorAll('#list li').map(el => el.textContent);
            JSON.stringify({ items, wd: navigator.webdriver, agent: localStorage.getItem('agent') });
            "#,
        );
        assert!(res.exception.is_none(), "unexpected error: {:?}", res.exception);
        let s = res.result.value.unwrap().as_str().unwrap().to_string();
        assert!(s.contains("\"A\",\"B\",\"C\""));
        assert!(s.contains("\"wd\":false"));
        assert!(s.contains("\"agent\":\"nero\""));
        assert_eq!(res.console.len(), 1);
    }
}
