use nero_core::sym;
use nero_dom::{Document, NodeFlags, NodeId, NodeKind};
use nero_layout::{BoxRect, LayoutTree};
use nero_style::{Display, StyleTree, Visibility};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXValue {
    #[serde(rename = "type")]
    pub value_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

impl AXValue {
    pub fn string(v: impl Into<String>) -> Self {
        Self {
            value_type: "string".into(),
            value: Some(Value::String(v.into())),
        }
    }

    pub fn role(v: impl Into<String>) -> Self {
        Self {
            value_type: "role".into(),
            value: Some(Value::String(v.into())),
        }
    }

    pub fn computed_string(v: impl Into<String>) -> Self {
        Self {
            value_type: "computedString".into(),
            value: Some(Value::String(v.into())),
        }
    }

    pub fn boolean(v: bool) -> Self {
        Self {
            value_type: "boolean".into(),
            value: Some(Value::Bool(v)),
        }
    }

    pub fn integer(v: i64) -> Self {
        Self {
            value_type: "integer".into(),
            value: Some(Value::Number(v.into())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AXProperty {
    pub name: String,
    pub value: AXValue,
}

/// Exact Chromium DevTools Protocol `Accessibility.AXNode` schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXNode {
    pub node_id: String,
    pub ignored: bool,
    pub role: AXValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<AXValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<AXValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<AXValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<AXProperty>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_dom_node_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
}

/// Deterministic short handle (`@e1`, `@e2`, ...) for AI agent actions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRef {
    pub ref_id: String,
    pub backend_dom_node_id: u32,
    pub role: String,
    pub tag: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    pub disabled: bool,
    pub checked: bool,
    pub focused: bool,
    pub visible: bool,
    pub rect: BoxRect,
    pub center: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotMode {
    Compact,
    Interactive,
    Full,
    Markdown,
    AxTree,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSnapshot {
    pub url: String,
    pub title: String,
    pub mode: SnapshotMode,
    pub text: String,
    pub interactive_count: usize,
    pub refs: Vec<AgentRef>,
}

#[derive(Debug, Clone, Default)]
pub struct AXTree {
    pub nodes: Vec<AXNode>,
    pub refs: Vec<AgentRef>,
    pub ref_to_node: HashMap<String, NodeId>,
    pub node_to_ref: HashMap<NodeId, String>,
}

impl AXTree {
    pub fn build(doc: &Document, styles: &StyleTree, layout: &LayoutTree, page_url: &str) -> Self {
        // Single O(N) pre-pass for O(1) `#id` and `<label for="...">` lookups (eliminates O(N^2) scans!)
        let mut id_index: HashMap<&str, NodeId> = HashMap::new();
        let mut label_for_index: HashMap<&str, NodeId> = HashMap::new();
        for nid in doc.descendants(doc.root()) {
            let n = doc.node(nid);
            if n.kind != NodeKind::Element {
                continue;
            }
            if let Some(eid) = doc.id_attr(nid) {
                if !eid.is_empty() {
                    id_index.entry(eid).or_insert(nid);
                }
            }
            if n.tag == sym::LABEL {
                if let Some(target) = doc.get_attr(nid, sym::FOR) {
                    if !target.is_empty() {
                        label_for_index.entry(target).or_insert(nid);
                    }
                }
            }
        }

        let mut builder = AXBuilder {
            doc,
            styles,
            layout,
            page_url,
            id_index,
            label_for_index,
            nodes: Vec::with_capacity(doc.node_count() / 2),
            refs: Vec::new(),
            ref_to_node: HashMap::new(),
            node_to_ref: HashMap::new(),
            next_ax_id: 1,
            next_ref_id: 1,
        };
        builder.build_root();
        builder.nodes.shrink_to_fit();
        builder.refs.shrink_to_fit();
        builder.ref_to_node.shrink_to_fit();
        builder.node_to_ref.shrink_to_fit();
        AXTree {
            nodes: builder.nodes,
            refs: builder.refs,
            ref_to_node: builder.ref_to_node,
            node_to_ref: builder.node_to_ref,
        }
    }

    pub fn resolve_ref(&self, ref_id: &str) -> Option<NodeId> {
        let normalized = if ref_id.starts_with('@') {
            ref_id.to_string()
        } else {
            format!("@{ref_id}")
        };
        self.ref_to_node.get(&normalized).copied()
    }

    pub fn render_snapshot(&self, url: &str, title: &str, mode: SnapshotMode, max_chars: usize) -> AgentSnapshot {
        let mut out = String::with_capacity(2048);
        out.push_str(&format!("# Page: {title}\nURL: {url}\n\n"));

        match mode {
            SnapshotMode::Interactive => {
                for r in &self.refs {
                    let mut line = format!("[{}] {} \"{}\"", r.ref_id, r.role, truncate(&r.name, 80));
                    if let Some(v) = &r.value {
                        if !v.is_empty() {
                            line.push_str(&format!(" value=\"{}\"", truncate(v, 60)));
                        }
                    }
                    if let Some(h) = &r.href {
                        line.push_str(&format!(" href=\"{}\"", truncate(h, 80)));
                    }
                    if r.disabled {
                        line.push_str(" [disabled]");
                    }
                    if r.checked {
                        line.push_str(" [checked]");
                    }
                    if r.focused {
                        line.push_str(" [focused]");
                    }
                    out.push_str(&line);
                    out.push('\n');
                    if out.len() >= max_chars {
                        out.push_str("... [truncated]\n");
                        break;
                    }
                }
            }
            SnapshotMode::Compact | SnapshotMode::Full => {
                let node_map: HashMap<&str, &AXNode> = self
                    .nodes
                    .iter()
                    .map(|n| (n.node_id.as_str(), n))
                    .collect();
                if let Some(root) = self.nodes.first() {
                    self.render_ax_recursive(root, &node_map, 0, mode == SnapshotMode::Full, max_chars, &mut out);
                }
            }
            SnapshotMode::AxTree => {
                if let Ok(json) = serde_json::to_string_pretty(&self.nodes) {
                    out = truncate(&json, max_chars);
                }
            }
            SnapshotMode::Markdown => {}
        }

        AgentSnapshot {
            url: url.to_string(),
            title: title.to_string(),
            mode,
            text: out,
            interactive_count: self.refs.len(),
            refs: self.refs.clone(),
        }
    }

    fn render_ax_recursive(
        &self,
        node: &AXNode,
        map: &HashMap<&str, &AXNode>,
        depth: usize,
        include_generic: bool,
        max_chars: usize,
        out: &mut String,
    ) {
        if out.len() >= max_chars {
            return;
        }
        let role = node
            .role
            .value
            .as_ref()
            .and_then(|v| v.as_str())
            .unwrap_or("generic");
        let name = node
            .name
            .as_ref()
            .and_then(|n| n.value.as_ref())
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let ref_tag = node
            .backend_dom_node_id
            .and_then(|bid| self.node_to_ref.get(&NodeId(bid)))
            .map(|r| format!(" [{r}]"))
            .unwrap_or_default();

        let should_emit = !node.ignored
            && (include_generic
                || !matches!(role, "generic" | "none" | "presentation")
                || !ref_tag.is_empty());

        let next_depth = if should_emit && role != "RootWebArea" {
            for _ in 0..depth.min(12) {
                out.push_str("  ");
            }
            out.push_str("- ");
            out.push_str(role);
            out.push_str(&ref_tag);
            if !name.is_empty() {
                out.push_str(": \"");
                out.push_str(&truncate(name, 140));
                out.push('"');
            }
            if let Some(val) = node.value.as_ref().and_then(|v| v.value.as_ref()).and_then(|v| v.as_str()) {
                if !val.is_empty() {
                    out.push_str(&format!(" (value=\"{}\")", truncate(val, 60)));
                }
            }
            for prop in &node.properties {
                if matches!(prop.name.as_str(), "disabled" | "checked" | "expanded" | "required" | "level" | "focused") {
                    if let Some(pv) = &prop.value.value {
                        if pv != &Value::Bool(false) {
                            out.push_str(&format!(" {}={}", prop.name, pv));
                        }
                    }
                }
            }
            out.push('\n');
            depth + 1
        } else {
            depth
        };

        for cid in &node.child_ids {
            if let Some(child) = map.get(cid.as_str()) {
                self.render_ax_recursive(child, map, next_depth, include_generic, max_chars, out);
            }
        }
    }

    pub fn memory_bytes(&self) -> usize {
        self.nodes.capacity() * 192 + self.refs.capacity() * 160
    }
}

struct AXBuilder<'a> {
    doc: &'a Document,
    styles: &'a StyleTree,
    layout: &'a LayoutTree,
    page_url: &'a str,
    id_index: HashMap<&'a str, NodeId>,
    label_for_index: HashMap<&'a str, NodeId>,
    nodes: Vec<AXNode>,
    refs: Vec<AgentRef>,
    ref_to_node: HashMap<String, NodeId>,
    node_to_ref: HashMap<NodeId, String>,
    next_ax_id: u32,
    next_ref_id: u32,
}

impl<'a> AXBuilder<'a> {
    fn alloc_id(&mut self) -> String {
        let id = self.next_ax_id;
        self.next_ax_id += 1;
        id.to_string()
    }

    fn build_root(&mut self) {
        let root_id = self.alloc_id();
        let root_idx = self.nodes.len();
        self.nodes.push(AXNode {
            node_id: root_id.clone(),
            ignored: false,
            role: AXValue::role("RootWebArea"),
            name: Some(AXValue::computed_string(self.doc.title())),
            description: None,
            value: None,
            properties: vec![AXProperty {
                name: "url".into(),
                value: AXValue::string(self.page_url),
            }],
            child_ids: Vec::new(),
            backend_dom_node_id: Some(0),
            parent_id: None,
        });

        let start = self.doc.body().unwrap_or_else(|| self.doc.root());
        let mut child_ids = Vec::new();
        for c in self.doc.children(start) {
            self.visit(c, &root_id, &mut child_ids, 0);
        }
        self.nodes[root_idx].child_ids = child_ids;
    }

    fn visit(&mut self, id: NodeId, parent_ax_id: &str, parent_children: &mut Vec<String>, depth: usize) {
        if depth > 128 {
            return;
        }
        let node = self.doc.node(id);
        match node.kind {
            NodeKind::Text => {
                let txt = self.doc.node_text(id).trim();
                if txt.is_empty() {
                    return;
                }
                let ax_id = self.alloc_id();
                self.nodes.push(AXNode {
                    node_id: ax_id.clone(),
                    ignored: false,
                    role: AXValue::role("StaticText"),
                    name: Some(AXValue::computed_string(txt)),
                    description: None,
                    value: None,
                    properties: Vec::new(),
                    child_ids: Vec::new(),
                    backend_dom_node_id: Some(id.0),
                    parent_id: Some(parent_ax_id.to_string()),
                });
                parent_children.push(ax_id);
            }
            NodeKind::Element => {
                if self.is_hidden(id) {
                    return;
                }
                let role = self.compute_role(id);
                let is_interactive = self.is_interactive(id, &role);
                let name = self.compute_acc_name(id, &role);
                let value = self.compute_value(id);

                let mut props = Vec::new();
                if let Some(level) = heading_level(node.tag) {
                    props.push(AXProperty {
                        name: "level".into(),
                        value: AXValue::integer(level),
                    });
                }
                if self.doc.is_disabled(id) {
                    props.push(AXProperty {
                        name: "disabled".into(),
                        value: AXValue::boolean(true),
                    });
                }
                if self.doc.is_checked(id) || self.doc.get_attr(id, sym::ARIA_CHECKED) == Some("true") {
                    props.push(AXProperty {
                        name: "checked".into(),
                        value: AXValue::boolean(true),
                    });
                }
                if node.flags.contains(NodeFlags::FOCUSED) {
                    props.push(AXProperty {
                        name: "focused".into(),
                        value: AXValue::boolean(true),
                    });
                }
                if self.doc.has_attr(id, sym::REQUIRED) || self.doc.get_attr(id, sym::ARIA_REQUIRED) == Some("true") {
                    props.push(AXProperty {
                        name: "required".into(),
                        value: AXValue::boolean(true),
                    });
                }
                if let Some(exp) = self.doc.get_attr(id, sym::ARIA_EXPANDED) {
                    props.push(AXProperty {
                        name: "expanded".into(),
                        value: AXValue::boolean(exp == "true"),
                    });
                }
                if self.doc.has_attr(id, sym::READONLY) {
                    props.push(AXProperty {
                        name: "readonly".into(),
                        value: AXValue::boolean(true),
                    });
                }
                if let Some(pressed) = self.doc.get_attr(id, sym::ARIA_PRESSED) {
                    props.push(AXProperty {
                        name: "pressed".into(),
                        value: AXValue::string(pressed),
                    });
                }
                if let Some(sel) = self.doc.get_attr(id, sym::ARIA_SELECTED) {
                    props.push(AXProperty {
                        name: "selected".into(),
                        value: AXValue::boolean(sel == "true"),
                    });
                }
                if self.doc.get_attr(id, sym::ARIA_MODAL) == Some("true") {
                    props.push(AXProperty {
                        name: "modal".into(),
                        value: AXValue::boolean(true),
                    });
                }
                if let Some(cur) = self.doc.get_attr(id, sym::ARIA_CURRENT) {
                    if cur != "false" {
                        props.push(AXProperty {
                            name: "current".into(),
                            value: AXValue::string(cur),
                        });
                    }
                }
                if let Some(popup) = self.doc.get_attr(id, sym::ARIA_HASPOPUP) {
                    if popup != "false" {
                        props.push(AXProperty {
                            name: "hasPopup".into(),
                            value: AXValue::string(popup),
                        });
                    }
                }
                if let Some(inv) = self.doc.get_attr_str(id, "aria-invalid") {
                    if inv != "false" {
                        props.push(AXProperty {
                            name: "invalid".into(),
                            value: AXValue::string(inv),
                        });
                    }
                }
                if let Some(href) = self.doc.get_attr(id, sym::HREF) {
                    props.push(AXProperty {
                        name: "url".into(),
                        value: AXValue::string(href),
                    });
                }

                if is_interactive {
                    let ref_id = format!("@e{}", self.next_ref_id);
                    self.next_ref_id += 1;
                    let rect = self
                        .layout
                        .get(id)
                        .map(|b| b.rect)
                        .unwrap_or_default();
                    let visible = self.layout.get(id).map(|b| b.visible).unwrap_or(true);
                    self.ref_to_node.insert(ref_id.clone(), id);
                    self.node_to_ref.insert(id, ref_id.clone());
                    self.refs.push(AgentRef {
                        ref_id,
                        backend_dom_node_id: id.0,
                        role: role.clone(),
                        tag: node.tag.as_str().to_string(),
                        name: name.clone(),
                        value: value.clone(),
                        href: self.doc.get_attr(id, sym::HREF).map(|s| s.to_string()),
                        input_type: self.doc.get_attr(id, sym::TYPE).map(|s| s.to_string()),
                        disabled: self.doc.is_disabled(id),
                        checked: self.doc.is_checked(id),
                        focused: node.flags.contains(NodeFlags::FOCUSED),
                        visible,
                        rect,
                        center: rect.center(),
                    });
                }

                let description = self.compute_acc_description(id);

                let ax_id = self.alloc_id();
                let my_idx = self.nodes.len();
                self.nodes.push(AXNode {
                    node_id: ax_id.clone(),
                    ignored: role == "none" || role == "presentation",
                    role: AXValue::role(role.clone()),
                    name: if name.is_empty() {
                        None
                    } else {
                        Some(AXValue::computed_string(name))
                    },
                    description: description.map(AXValue::computed_string),
                    value: value.map(AXValue::string),
                    properties: props,
                    child_ids: Vec::new(),
                    backend_dom_node_id: Some(id.0),
                    parent_id: Some(parent_ax_id.to_string()),
                });
                parent_children.push(ax_id.clone());

                // Leaf interactive controls don't duplicate static text children if name already captures it
                let skip_children = matches!(
                    role.as_str(),
                    "textbox" | "searchbox" | "checkbox" | "radio" | "img"
                );
                if !skip_children {
                    let mut child_ids = Vec::new();
                    for c in self.doc.children(id) {
                        self.visit(c, &ax_id, &mut child_ids, depth + 1);
                    }
                    self.nodes[my_idx].child_ids = child_ids;
                }
            }
            _ => {}
        }
    }

    fn is_hidden(&self, id: NodeId) -> bool {
        let n = self.doc.node(id);
        if n.flags.contains(NodeFlags::HIDDEN) || self.doc.is_inert(id) {
            return true;
        }
        if matches!(
            n.tag,
            sym::SCRIPT | sym::STYLE | sym::HEAD | sym::NOSCRIPT | sym::TEMPLATE | sym::META | sym::LINK
        ) {
            return true;
        }
        if self.doc.get_attr(id, sym::ARIA_HIDDEN) == Some("true") {
            return true;
        }
        if let Some(st) = self.styles.get(id) {
            if st.display == Display::None || st.visibility != Visibility::Visible {
                return true;
            }
        }
        false
    }

    /// AccName 1.2 accessible description (`aria-describedby` -> `title`).
    fn compute_acc_description(&self, id: NodeId) -> Option<String> {
        if let Some(desc_by) = self.doc.get_attr(id, sym::ARIA_DESCRIBEDBY) {
            let mut parts = Vec::new();
            for target in desc_by.split_ascii_whitespace() {
                if let Some(&nid) = self.id_index.get(target) {
                    let t = self.doc.inner_text(nid);
                    if !t.is_empty() {
                        parts.push(t);
                    }
                }
            }
            if !parts.is_empty() {
                return Some(parts.join(" "));
            }
        }
        self.doc
            .get_attr(id, sym::TITLE)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn compute_role(&self, id: NodeId) -> String {
        if let Some(explicit) = self.doc.get_attr(id, sym::ROLE) {
            let first = explicit.split_ascii_whitespace().next().unwrap_or("");
            if !first.is_empty() {
                return first.to_ascii_lowercase();
            }
        }
        let tag = self.doc.node(id).tag;
        match tag {
            sym::A if self.doc.has_attr(id, sym::HREF) => "link",
            sym::BUTTON | sym::SUMMARY => "button",
            sym::INPUT => {
                let ty = self.doc.get_attr(id, sym::TYPE).unwrap_or("text").to_ascii_lowercase();
                match ty.as_str() {
                    "button" | "submit" | "reset" | "image" => "button",
                    "checkbox" => "checkbox",
                    "radio" => "radio",
                    "search" => "searchbox",
                    "range" => "slider",
                    "number" => "spinbutton",
                    "hidden" => "none",
                    _ => "textbox",
                }
            }
            sym::TEXTAREA => "textbox",
            sym::SELECT => "combobox",
            sym::OPTION => "option",
            sym::H1 | sym::H2 | sym::H3 | sym::H4 | sym::H5 | sym::H6 => "heading",
            sym::NAV => "navigation",
            sym::MAIN => "main",
            sym::HEADER => "banner",
            sym::FOOTER => "contentinfo",
            sym::ASIDE => "complementary",
            sym::ARTICLE => "article",
            sym::SECTION => "region",
            sym::FORM => "form",
            sym::IMG => "img",
            sym::TABLE => "table",
            sym::TR => "row",
            sym::TH => "columnheader",
            sym::TD => "cell",
            sym::UL | sym::OL => "list",
            sym::LI => "listitem",
            sym::DIALOG => "dialog",
            sym::P => "paragraph",
            _ => "generic",
        }
        .to_string()
    }

    fn is_interactive(&self, id: NodeId, role: &str) -> bool {
        if matches!(
            role,
            "link"
                | "button"
                | "textbox"
                | "searchbox"
                | "combobox"
                | "checkbox"
                | "radio"
                | "switch"
                | "tab"
                | "menuitem"
                | "slider"
                | "spinbutton"
        ) {
            return true;
        }
        if let Some(ti) = self.doc.get_attr(id, sym::TABINDEX) {
            if ti.trim().parse::<i32>().map(|v| v >= 0).unwrap_or(false) {
                return true;
            }
        }
        self.doc.get_attr_str(id, "onclick").is_some()
    }

    /// AccName 1.2 accessible name computation (O(1) `#id` and `<label for>` resolution).
    fn compute_acc_name(&self, id: NodeId, role: &str) -> String {
        if let Some(labelled_by) = self.doc.get_attr(id, sym::ARIA_LABELLEDBY) {
            let mut parts = Vec::new();
            for target in labelled_by.split_ascii_whitespace() {
                if let Some(&nid) = self.id_index.get(target) {
                    let t = self.doc.inner_text(nid);
                    if !t.is_empty() {
                        parts.push(t);
                    }
                }
            }
            if !parts.is_empty() {
                return parts.join(" ");
            }
        }
        if let Some(lbl) = self.doc.get_attr(id, sym::ARIA_LABEL) {
            let t = lbl.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
        // Associated `<label for="id">` via O(1) index
        if !self.label_for_index.is_empty() {
            if let Some(elem_id) = self.doc.id_attr(id) {
                if let Some(&label_nid) = self.label_for_index.get(elem_id) {
                    let t = self.doc.inner_text(label_nid);
                    if !t.is_empty() {
                        return t;
                    }
                }
            }
        }
        // Wrapping `<label>`
        for anc in self.doc.ancestors(id) {
            if self.doc.node(anc).tag == sym::LABEL {
                let t = self.doc.inner_text(anc);
                if !t.is_empty() {
                    return t;
                }
                break;
            }
        }
        if let Some(alt) = self.doc.get_attr(id, sym::ALT) {
            if !alt.trim().is_empty() {
                return alt.trim().to_string();
            }
        }
        if let Some(ph) = self.doc.get_attr(id, sym::PLACEHOLDER) {
            if !ph.trim().is_empty() {
                return ph.trim().to_string();
            }
        }
        if self.doc.node(id).tag == sym::INPUT {
            if let Some(v) = self.doc.get_attr(id, sym::VALUE) {
                if matches!(role, "button") && !v.trim().is_empty() {
                    return v.trim().to_string();
                }
            }
            if let Some(name) = self.doc.get_attr(id, sym::NAME) {
                if !name.trim().is_empty() {
                    return name.trim().to_string();
                }
            }
        }
        if matches!(role, "link" | "button" | "heading" | "option" | "tab" | "menuitem" | "columnheader" | "cell") {
            let t = self.doc.inner_text(id);
            if !t.is_empty() {
                return t;
            }
        }
        self.doc
            .get_attr(id, sym::TITLE)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    fn compute_value(&self, id: NodeId) -> Option<String> {
        let tag = self.doc.node(id).tag;
        if matches!(tag, sym::INPUT | sym::TEXTAREA | sym::SELECT) {
            let v = self.doc.form_value(id);
            return Some(v);
        }
        self.doc.get_attr(id, sym::ARIA_VALUENOW).map(|s| s.to_string())
    }
}

fn heading_level(tag: nero_core::Sym) -> Option<i64> {
    match tag {
        sym::H1 => Some(1),
        sym::H2 => Some(2),
        sym::H3 => Some(3),
        sym::H4 => Some(4),
        sym::H5 => Some(5),
        sym::H6 => Some(6),
        _ => None,
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('\u{2026}');
        out
    }
}
