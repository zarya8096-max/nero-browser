use nero_dom::NodeId;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::Stmt;

#[derive(Debug, Clone)]
pub enum JsValue {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Rc<RefCell<Vec<JsValue>>>),
    Object(Rc<RefCell<HashMap<String, JsValue>>>),
    Map(Rc<RefCell<HashMap<String, JsValue>>>),
    Set(Rc<RefCell<Vec<JsValue>>>),
    UrlSearchParams(Rc<RefCell<Vec<(String, String)>>>),
    Promise(Box<JsValue>),
    DomNode(NodeId),
    HostObject(HostKind),
    Function(Rc<JsFunction>),
    NativeFn(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKind {
    Window,
    Document,
    Navigator,
    Location,
    Screen,
    Console,
    LocalStorage,
    SessionStorage,
    Performance,
    Chrome,
    Math,
    Json,
    ObjectCtor,
    ArrayCtor,
    DateCtor,
    PromiseCtor,
    ClassList(NodeId),
}

#[derive(Debug, Clone)]
pub struct JsFunction {
    pub name: Option<String>,
    pub params: Vec<String>,
    pub body: Vec<Stmt>,
    pub env: Rc<RefCell<Scope>>,
}

#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub vars: HashMap<String, JsValue>,
    pub parent: Option<Rc<RefCell<Scope>>>,
}

impl Scope {
    pub fn new(parent: Option<Rc<RefCell<Scope>>>) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            vars: HashMap::new(),
            parent,
        }))
    }

    pub fn get(scope: &Rc<RefCell<Self>>, name: &str) -> Option<JsValue> {
        let s = scope.borrow();
        if let Some(v) = s.vars.get(name) {
            return Some(v.clone());
        }
        s.parent.as_ref().and_then(|p| Self::get(p, name))
    }

    pub fn set(scope: &Rc<RefCell<Self>>, name: &str, val: JsValue) -> bool {
        let mut s = scope.borrow_mut();
        if s.vars.contains_key(name) {
            s.vars.insert(name.to_string(), val);
            return true;
        }
        if let Some(p) = &s.parent {
            return Self::set(p, name, val);
        }
        false
    }

    pub fn define(scope: &Rc<RefCell<Self>>, name: impl Into<String>, val: JsValue) {
        scope.borrow_mut().vars.insert(name.into(), val);
    }
}

impl JsValue {
    pub fn is_truthy(&self) -> bool {
        match self {
            JsValue::Undefined | JsValue::Null => false,
            JsValue::Bool(b) => *b,
            JsValue::Number(n) => *n != 0.0 && !n.is_nan(),
            JsValue::String(s) => !s.is_empty(),
            _ => true,
        }
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, JsValue::Undefined | JsValue::Null)
    }

    pub fn to_number(&self) -> f64 {
        match self {
            JsValue::Undefined => f64::NAN,
            JsValue::Null => 0.0,
            JsValue::Bool(b) => if *b { 1.0 } else { 0.0 },
            JsValue::Number(n) => *n,
            JsValue::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    0.0
                } else {
                    t.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
            _ => f64::NAN,
        }
    }

    pub fn to_js_string(&self) -> String {
        match self {
            JsValue::Undefined => "undefined".into(),
            JsValue::Null => "null".into(),
            JsValue::Bool(b) => b.to_string(),
            JsValue::Number(n) => {
                if n.is_nan() {
                    "NaN".into()
                } else if n.is_infinite() {
                    if *n > 0.0 { "Infinity".into() } else { "-Infinity".into() }
                } else if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            JsValue::String(s) => s.clone(),
            JsValue::Array(arr) => arr
                .borrow()
                .iter()
                .map(|v| v.to_js_string())
                .collect::<Vec<_>>()
                .join(","),
            JsValue::UrlSearchParams(params) => {
                let mut dummy = url::Url::parse("http://localhost/").unwrap();
                {
                    let mut qp = dummy.query_pairs_mut();
                    for (k, v) in params.borrow().iter() {
                        qp.append_pair(k, v);
                    }
                }
                dummy.query().unwrap_or("").to_string()
            }
            JsValue::Object(_)
            | JsValue::Map(_)
            | JsValue::Set(_)
            | JsValue::Promise(_)
            | JsValue::HostObject(_) => "[object Object]".into(),
            JsValue::DomNode(id) => format!("[object Element#{:?}]", id.0),
            JsValue::Function(_) | JsValue::NativeFn(_) => "[Function]".into(),
        }
    }

    pub fn type_of(&self) -> &'static str {
        match self {
            JsValue::Undefined => "undefined",
            JsValue::Null
            | JsValue::Array(_)
            | JsValue::Object(_)
            | JsValue::Map(_)
            | JsValue::Set(_)
            | JsValue::UrlSearchParams(_)
            | JsValue::Promise(_)
            | JsValue::DomNode(_)
            | JsValue::HostObject(_) => "object",
            JsValue::Bool(_) => "boolean",
            JsValue::Number(_) => "number",
            JsValue::String(_) => "string",
            JsValue::Function(_) | JsValue::NativeFn(_) => "function",
        }
    }

    pub fn strict_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (JsValue::Undefined, JsValue::Undefined) => true,
            (JsValue::Null, JsValue::Null) => true,
            (JsValue::Bool(a), JsValue::Bool(b)) => a == b,
            (JsValue::Number(a), JsValue::Number(b)) => a == b,
            (JsValue::String(a), JsValue::String(b)) => a == b,
            (JsValue::DomNode(a), JsValue::DomNode(b)) => a == b,
            (JsValue::HostObject(a), JsValue::HostObject(b)) => a == b,
            (JsValue::Array(a), JsValue::Array(b)) => Rc::ptr_eq(a, b),
            (JsValue::Object(a), JsValue::Object(b)) => Rc::ptr_eq(a, b),
            (JsValue::UrlSearchParams(a), JsValue::UrlSearchParams(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub fn loose_eq(&self, other: &Self) -> bool {
        if self.strict_eq(other) {
            return true;
        }
        match (self, other) {
            (JsValue::Null, JsValue::Undefined) | (JsValue::Undefined, JsValue::Null) => true,
            (JsValue::Number(a), JsValue::String(_)) => *a == other.to_number(),
            (JsValue::String(_), JsValue::Number(b)) => self.to_number() == *b,
            (JsValue::Bool(_), _) => self.to_number() == other.to_number(),
            (_, JsValue::Bool(_)) => self.to_number() == other.to_number(),
            _ => false,
        }
    }

    pub fn to_json(&self) -> JsonValue {
        self.to_json_depth(0)
    }

    fn to_json_depth(&self, depth: usize) -> JsonValue {
        if depth > 16 {
            return JsonValue::Null;
        }
        match self {
            JsValue::Undefined | JsValue::Null => JsonValue::Null,
            JsValue::Bool(b) => JsonValue::Bool(*b),
            JsValue::Number(n) => {
                if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 {
                    JsonValue::Number((*n as i64).into())
                } else {
                    serde_json::Number::from_f64(*n)
                        .map(JsonValue::Number)
                        .unwrap_or(JsonValue::Null)
                }
            }
            JsValue::String(s) => JsonValue::String(s.clone()),
            JsValue::Array(arr) => JsonValue::Array(
                arr.borrow()
                    .iter()
                    .map(|v| v.to_json_depth(depth + 1))
                    .collect(),
            ),
            JsValue::Object(obj) => {
                let mut m = Map::new();
                for (k, v) in obj.borrow().iter() {
                    if !matches!(v, JsValue::Undefined | JsValue::Function(_) | JsValue::NativeFn(_)) {
                        m.insert(k.clone(), v.to_json_depth(depth + 1));
                    }
                }
                JsonValue::Object(m)
            }
            JsValue::Map(m) => {
                let mut out = Map::new();
                for (k, v) in m.borrow().iter() {
                    out.insert(k.clone(), v.to_json_depth(depth + 1));
                }
                JsonValue::Object(out)
            }
            JsValue::Set(s) => JsonValue::Array(
                s.borrow()
                    .iter()
                    .map(|v| v.to_json_depth(depth + 1))
                    .collect(),
            ),
            JsValue::UrlSearchParams(_) => JsonValue::String(self.to_js_string()),
            JsValue::Promise(inner) => inner.to_json_depth(depth + 1),
            JsValue::DomNode(id) => serde_json::json!({ "__domNodeId": id.0 }),
            JsValue::HostObject(k) => JsonValue::String(format!("[HostObject {k:?}]")),
            JsValue::Function(_) | JsValue::NativeFn(_) => JsonValue::Null,
        }
    }

    pub fn from_json(v: JsonValue) -> Self {
        match v {
            JsonValue::Null => JsValue::Null,
            JsonValue::Bool(b) => JsValue::Bool(b),
            JsonValue::Number(n) => JsValue::Number(n.as_f64().unwrap_or(0.0)),
            JsonValue::String(s) => JsValue::String(s),
            JsonValue::Array(arr) => JsValue::Array(Rc::new(RefCell::new(
                arr.into_iter().map(Self::from_json).collect(),
            ))),
            JsonValue::Object(map) => {
                let mut m = HashMap::with_capacity(map.len());
                for (k, val) in map {
                    m.insert(k, Self::from_json(val));
                }
                JsValue::Object(Rc::new(RefCell::new(m)))
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpRemoteObject {
    #[serde(rename = "type")]
    pub obj_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<JsonValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl JsValue {
    pub fn to_cdp_remote_object(&self) -> CdpRemoteObject {
        match self {
            JsValue::Undefined => CdpRemoteObject {
                obj_type: "undefined".into(),
                subtype: None,
                value: None,
                description: Some("undefined".into()),
            },
            JsValue::Null => CdpRemoteObject {
                obj_type: "object".into(),
                subtype: Some("null".into()),
                value: Some(JsonValue::Null),
                description: Some("null".into()),
            },
            JsValue::Bool(b) => CdpRemoteObject {
                obj_type: "boolean".into(),
                subtype: None,
                value: Some(JsonValue::Bool(*b)),
                description: Some(b.to_string()),
            },
            JsValue::Number(_) => CdpRemoteObject {
                obj_type: "number".into(),
                subtype: None,
                value: Some(self.to_json()),
                description: Some(self.to_js_string()),
            },
            JsValue::String(s) => CdpRemoteObject {
                obj_type: "string".into(),
                subtype: None,
                value: Some(JsonValue::String(s.clone())),
                description: Some(s.clone()),
            },
            JsValue::Array(_) => CdpRemoteObject {
                obj_type: "object".into(),
                subtype: Some("array".into()),
                value: Some(self.to_json()),
                description: Some("Array".into()),
            },
            JsValue::DomNode(id) => CdpRemoteObject {
                obj_type: "object".into(),
                subtype: Some("node".into()),
                value: Some(serde_json::json!({ "backendNodeId": id.0 })),
                description: Some(format!("Element#{}", id.0)),
            },
            JsValue::Function(_) | JsValue::NativeFn(_) => CdpRemoteObject {
                obj_type: "function".into(),
                subtype: None,
                value: None,
                description: Some("function() { [native code] }".into()),
            },
            _ => CdpRemoteObject {
                obj_type: "object".into(),
                subtype: None,
                value: Some(self.to_json()),
                description: Some("Object".into()),
            },
        }
    }
}
