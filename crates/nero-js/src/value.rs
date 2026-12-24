use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

/// CDP-compatible `Runtime.RemoteObject` representation returned by JS evaluation.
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

impl CdpRemoteObject {
    pub fn undefined() -> Self {
        Self {
            obj_type: "undefined".into(),
            subtype: None,
            value: None,
            description: Some("undefined".into()),
        }
    }

    pub fn from_json_value(v: JsonValue) -> Self {
        match &v {
            JsonValue::Null => Self {
                obj_type: "object".into(),
                subtype: Some("null".into()),
                value: Some(JsonValue::Null),
                description: Some("null".into()),
            },
            JsonValue::Bool(b) => Self {
                obj_type: "boolean".into(),
                subtype: None,
                value: Some(v.clone()),
                description: Some(b.to_string()),
            },
            JsonValue::Number(n) => Self {
                obj_type: "number".into(),
                subtype: None,
                value: Some(v.clone()),
                description: Some(n.to_string()),
            },
            JsonValue::String(s) => Self {
                obj_type: "string".into(),
                subtype: None,
                value: Some(v.clone()),
                description: Some(s.clone()),
            },
            JsonValue::Array(_) => Self {
                obj_type: "object".into(),
                subtype: Some("array".into()),
                value: Some(v),
                description: Some("Array".into()),
            },
            JsonValue::Object(map) => {
                if let Some(nid) = map.get("__domNodeId").and_then(|x| x.as_u64()) {
                    Self {
                        obj_type: "object".into(),
                        subtype: Some("node".into()),
                        value: Some(serde_json::json!({ "backendNodeId": nid })),
                        description: Some(format!("Element#{nid}")),
                    }
                } else {
                    Self {
                        obj_type: "object".into(),
                        subtype: None,
                        value: Some(v),
                        description: Some("Object".into()),
                    }
                }
            }
        }
    }
}
