use crate::entities::{escape_html_attr, escape_html_text};
use bitflags::bitflags;
use nero_core::{intern_lower, sym, Sym};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Compact 4-byte arena index representing a DOM node. `NodeId(0)` is always the Document root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[repr(transparent)]
pub struct NodeId(pub u32);

impl NodeId {
    pub const DOCUMENT: NodeId = NodeId(0);

    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum NodeKind {
    Document = 0,
    Doctype = 1,
    Element = 2,
    Text = 3,
    Comment = 4,
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct NodeFlags: u16 {
        const HIDDEN   = 1 << 0;
        const CHECKED  = 1 << 1;
        const DISABLED = 1 << 2;
        const SELECTED = 1 << 3;
        const FOCUSED  = 1 << 4;
        const OPEN     = 1 << 5;
        const SVG      = 1 << 6;
        const REMOVED  = 1 << 7;
    }
}

/// Compact 12-byte HTML attribute using a globally interned name and a text-slab value span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attr {
    pub name: Sym,
    pub val_start: u32,
    pub val_len: u32,
}

/// Compact 48-byte flat arena DOM node. Zero heap pointers per node.
#[derive(Debug, Clone, Copy)]
pub struct Node {
    pub kind: NodeKind,
    pub flags: NodeFlags,
    pub tag: Sym,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub attr_start: u32,
    pub attr_len: u16,
    pub text_start: u32,
    pub text_len: u32,
}

impl Node {
    #[inline]
    pub fn is_element(&self) -> bool {
        self.kind == NodeKind::Element
    }

    #[inline]
    pub fn is_text(&self) -> bool {
        self.kind == NodeKind::Text
    }
}

/// Flat Arena DOM Document: the entire HTML tree lives in 3 contiguous allocations
/// (`nodes`, `attrs`, `text_slab`), enabling ~25–50 KB per parsed page and sub-ms LZ4 freezing.
#[derive(Debug, Clone)]
pub struct Document {
    pub(crate) nodes: Vec<Node>,
    pub(crate) attrs: Vec<Attr>,
    pub(crate) text_slab: String,
    pub(crate) form_values: HashMap<NodeId, String>,
    pub focused_node: Option<NodeId>,
    pub quirks_mode: bool,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        let root = Node {
            kind: NodeKind::Document,
            flags: NodeFlags::empty(),
            tag: sym::EMPTY,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            attr_start: 0,
            attr_len: 0,
            text_start: 0,
            text_len: 0,
        };
        Self {
            nodes: vec![root],
            attrs: Vec::new(),
            text_slab: String::new(),
            form_values: HashMap::new(),
            focused_node: None,
            quirks_mode: false,
        }
    }

    pub fn with_capacity(nodes: usize, attrs: usize, text_bytes: usize) -> Self {
        let mut doc = Self {
            nodes: Vec::with_capacity(nodes.max(1)),
            attrs: Vec::with_capacity(attrs),
            text_slab: String::with_capacity(text_bytes),
            form_values: HashMap::new(),
            focused_node: None,
            quirks_mode: false,
        };
        doc.nodes.push(Node {
            kind: NodeKind::Document,
            flags: NodeFlags::empty(),
            tag: sym::EMPTY,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            attr_start: 0,
            attr_len: 0,
            text_start: 0,
            text_len: 0,
        });
        doc
    }

    #[inline]
    pub fn root(&self) -> NodeId {
        NodeId::DOCUMENT
    }

    #[inline]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.index())
    }

    #[inline]
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.index())
    }

    #[inline]
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    pub(crate) fn push_slab(&mut self, s: &str) -> (u32, u32) {
        if s.is_empty() {
            return (0, 0);
        }
        let start = self.text_slab.len() as u32;
        self.text_slab.push_str(s);
        (start, s.len() as u32)
    }

    #[inline]
    pub fn slab_str(&self, start: u32, len: u32) -> &str {
        if len == 0 {
            return "";
        }
        let s = start as usize;
        let e = s + len as usize;
        &self.text_slab[s..e]
    }

    pub fn create_doctype(&mut self, name: &str) -> NodeId {
        let (text_start, text_len) = self.push_slab(name);
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            kind: NodeKind::Doctype,
            flags: NodeFlags::empty(),
            tag: sym::EMPTY,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            attr_start: 0,
            attr_len: 0,
            text_start,
            text_len,
        });
        id
    }

    pub fn create_element(&mut self, tag: Sym) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        let attr_start = self.attrs.len() as u32;
        self.nodes.push(Node {
            kind: NodeKind::Element,
            flags: NodeFlags::empty(),
            tag,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            attr_start,
            attr_len: 0,
            text_start: 0,
            text_len: 0,
        });
        id
    }

    pub fn create_element_with_attrs(&mut self, tag: Sym, raw_attrs: &[(Sym, String)]) -> NodeId {
        let attr_start = self.attrs.len() as u32;
        let mut flags = NodeFlags::empty();
        let mut count = 0u16;

        for (name, val) in raw_attrs {
            if *name == sym::HIDDEN {
                flags.insert(NodeFlags::HIDDEN);
            } else if *name == sym::CHECKED {
                flags.insert(NodeFlags::CHECKED);
            } else if *name == sym::DISABLED {
                flags.insert(NodeFlags::DISABLED);
            } else if *name == sym::SELECTED {
                flags.insert(NodeFlags::SELECTED);
            } else if *name == sym::OPEN {
                flags.insert(NodeFlags::OPEN);
            }
            let (val_start, val_len) = self.push_slab(val);
            self.attrs.push(Attr {
                name: *name,
                val_start,
                val_len,
            });
            count = count.saturating_add(1);
        }

        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            kind: NodeKind::Element,
            flags,
            tag,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            attr_start,
            attr_len: count,
            text_start: 0,
            text_len: 0,
        });
        id
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        let (text_start, text_len) = self.push_slab(text);
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            kind: NodeKind::Text,
            flags: NodeFlags::empty(),
            tag: sym::EMPTY,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            attr_start: 0,
            attr_len: 0,
            text_start,
            text_len,
        });
        id
    }

    pub fn create_comment(&mut self, text: &str) -> NodeId {
        let (text_start, text_len) = self.push_slab(text);
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            kind: NodeKind::Comment,
            flags: NodeFlags::empty(),
            tag: sym::EMPTY,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            attr_start: 0,
            attr_len: 0,
            text_start,
            text_len,
        });
        id
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) {
        if parent == child {
            return;
        }
        // Detach from any existing parent first
        if self.nodes[child.index()].parent.is_some() {
            self.detach_node(child);
        }
        let prev_last = self.nodes[parent.index()].last_child;
        self.nodes[child.index()].parent = Some(parent);
        self.nodes[child.index()].prev_sibling = prev_last;
        self.nodes[child.index()].next_sibling = None;
        self.nodes[child.index()].flags.remove(NodeFlags::REMOVED);

        if let Some(last) = prev_last {
            self.nodes[last.index()].next_sibling = Some(child);
        } else {
            self.nodes[parent.index()].first_child = Some(child);
        }
        self.nodes[parent.index()].last_child = Some(child);
    }

    pub fn insert_before(&mut self, parent: NodeId, new_child: NodeId, reference: Option<NodeId>) {
        let Some(ref_id) = reference else {
            self.append_child(parent, new_child);
            return;
        };
        if self.nodes[ref_id.index()].parent != Some(parent) || new_child == ref_id {
            self.append_child(parent, new_child);
            return;
        }
        if self.nodes[new_child.index()].parent.is_some() {
            self.detach_node(new_child);
        }
        let prev = self.nodes[ref_id.index()].prev_sibling;
        self.nodes[new_child.index()].parent = Some(parent);
        self.nodes[new_child.index()].prev_sibling = prev;
        self.nodes[new_child.index()].next_sibling = Some(ref_id);
        self.nodes[new_child.index()].flags.remove(NodeFlags::REMOVED);

        self.nodes[ref_id.index()].prev_sibling = Some(new_child);
        if let Some(p) = prev {
            self.nodes[p.index()].next_sibling = Some(new_child);
        } else {
            self.nodes[parent.index()].first_child = Some(new_child);
        }
    }

    pub fn detach_node(&mut self, node: NodeId) {
        let Some(parent) = self.nodes[node.index()].parent.take() else {
            return;
        };
        let prev = self.nodes[node.index()].prev_sibling.take();
        let next = self.nodes[node.index()].next_sibling.take();

        if let Some(p) = prev {
            self.nodes[p.index()].next_sibling = next;
        } else {
            self.nodes[parent.index()].first_child = next;
        }

        if let Some(n) = next {
            self.nodes[n.index()].prev_sibling = prev;
        } else {
            self.nodes[parent.index()].last_child = prev;
        }
        self.nodes[node.index()].flags.insert(NodeFlags::REMOVED);
    }

    pub fn remove_all_children(&mut self, parent: NodeId) {
        let mut cur = self.nodes[parent.index()].first_child;
        while let Some(c) = cur {
            let next = self.nodes[c.index()].next_sibling;
            self.nodes[c.index()].parent = None;
            self.nodes[c.index()].prev_sibling = None;
            self.nodes[c.index()].next_sibling = None;
            self.nodes[c.index()].flags.insert(NodeFlags::REMOVED);
            cur = next;
        }
        self.nodes[parent.index()].first_child = None;
        self.nodes[parent.index()].last_child = None;
    }

    #[inline]
    pub fn attrs_slice(&self, id: NodeId) -> &[Attr] {
        let n = &self.nodes[id.index()];
        if n.attr_len == 0 {
            return &[];
        }
        let s = n.attr_start as usize;
        let e = s + n.attr_len as usize;
        &self.attrs[s..e]
    }

    pub fn attrs_iter(&self, id: NodeId) -> impl Iterator<Item = (Sym, &str)> + '_ {
        self.attrs_slice(id)
            .iter()
            .map(|a| (a.name, self.slab_str(a.val_start, a.val_len)))
    }

    #[inline]
    pub fn get_attr(&self, id: NodeId, name: Sym) -> Option<&str> {
        for a in self.attrs_slice(id) {
            if a.name == name {
                return Some(self.slab_str(a.val_start, a.val_len));
            }
        }
        None
    }

    #[inline]
    pub fn get_attr_str(&self, id: NodeId, name: &str) -> Option<&str> {
        self.get_attr(id, intern_lower(name))
    }

    #[inline]
    pub fn has_attr(&self, id: NodeId, name: Sym) -> bool {
        self.attrs_slice(id).iter().any(|a| a.name == name)
    }

    pub fn set_attr(&mut self, id: NodeId, name: Sym, value: &str) {
        if name == sym::HIDDEN {
            self.nodes[id.index()].flags.insert(NodeFlags::HIDDEN);
        } else if name == sym::CHECKED {
            self.nodes[id.index()].flags.insert(NodeFlags::CHECKED);
        } else if name == sym::DISABLED {
            self.nodes[id.index()].flags.insert(NodeFlags::DISABLED);
        } else if name == sym::SELECTED {
            self.nodes[id.index()].flags.insert(NodeFlags::SELECTED);
        } else if name == sym::OPEN {
            self.nodes[id.index()].flags.insert(NodeFlags::OPEN);
        }

        let (val_start, val_len) = self.push_slab(value);
        let n = self.nodes[id.index()];
        let s = n.attr_start as usize;
        let e = s + n.attr_len as usize;

        for attr in &mut self.attrs[s..e] {
            if attr.name == name {
                attr.val_start = val_start;
                attr.val_len = val_len;
                return;
            }
        }

        // Append new attribute: if this node's slice isn't at the end, relocate its slice contiguously.
        let new_attr = Attr {
            name,
            val_start,
            val_len,
        };
        if e == self.attrs.len() {
            self.attrs.push(new_attr);
            self.nodes[id.index()].attr_len = n.attr_len.saturating_add(1);
        } else {
            let new_start = self.attrs.len() as u32;
            let existing: Vec<Attr> = self.attrs[s..e].to_vec();
            self.attrs.extend_from_slice(&existing);
            self.attrs.push(new_attr);
            self.nodes[id.index()].attr_start = new_start;
            self.nodes[id.index()].attr_len = n.attr_len.saturating_add(1);
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: Sym) {
        if name == sym::HIDDEN {
            self.nodes[id.index()].flags.remove(NodeFlags::HIDDEN);
        } else if name == sym::CHECKED {
            self.nodes[id.index()].flags.remove(NodeFlags::CHECKED);
        } else if name == sym::DISABLED {
            self.nodes[id.index()].flags.remove(NodeFlags::DISABLED);
        } else if name == sym::SELECTED {
            self.nodes[id.index()].flags.remove(NodeFlags::SELECTED);
        } else if name == sym::OPEN {
            self.nodes[id.index()].flags.remove(NodeFlags::OPEN);
        }

        let n = self.nodes[id.index()];
        let s = n.attr_start as usize;
        let e = s + n.attr_len as usize;
        if let Some(pos) = self.attrs[s..e].iter().position(|a| a.name == name) {
            let abs = s + pos;
            if abs + 1 < e {
                self.attrs.copy_within(abs + 1..e, abs);
            }
            self.nodes[id.index()].attr_len = n.attr_len.saturating_sub(1);
        }
    }

    #[inline]
    pub fn id_attr(&self, id: NodeId) -> Option<&str> {
        self.get_attr(id, sym::ID)
    }

    #[inline]
    pub fn class_attr(&self, id: NodeId) -> Option<&str> {
        self.get_attr(id, sym::CLASS)
    }

    pub fn has_class(&self, id: NodeId, class_name: &str) -> bool {
        self.class_attr(id)
            .map(|c| c.split_ascii_whitespace().any(|tok| tok == class_name))
            .unwrap_or(false)
    }

    pub fn node_text(&self, id: NodeId) -> &str {
        let n = &self.nodes[id.index()];
        self.slab_str(n.text_start, n.text_len)
    }

    pub fn set_node_text(&mut self, id: NodeId, text: &str) {
        let (start, len) = self.push_slab(text);
        self.nodes[id.index()].text_start = start;
        self.nodes[id.index()].text_len = len;
    }

    /// Live form control value (falls back to HTML `value` attribute or `<textarea>` text).
    pub fn form_value(&self, id: NodeId) -> String {
        if let Some(v) = self.form_values.get(&id) {
            return v.clone();
        }
        let n = &self.nodes[id.index()];
        if n.tag == sym::TEXTAREA {
            return self.text_content(id);
        }
        if n.tag == sym::SELECT {
            let mut first_enabled: Option<String> = None;
            for child in self.descendants(id) {
                let cn = &self.nodes[child.index()];
                if cn.tag == sym::OPTION {
                    let val = self
                        .get_attr(child, sym::VALUE)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| self.text_content(child).trim().to_string());
                    if cn.flags.contains(NodeFlags::SELECTED) {
                        return val;
                    }
                    if first_enabled.is_none() && !cn.flags.contains(NodeFlags::DISABLED) {
                        first_enabled = Some(val);
                    }
                }
            }
            if let Some(first) = first_enabled {
                return first;
            }
        }
        self.get_attr(id, sym::VALUE).unwrap_or("").to_string()
    }

    pub fn set_form_value(&mut self, id: NodeId, value: String) {
        if self.nodes[id.index()].tag == sym::SELECT {
            let options: Vec<NodeId> = self
                .descendants(id)
                .filter(|&n| self.nodes[n.index()].tag == sym::OPTION)
                .collect();
            for opt in options {
                let opt_val = self
                    .get_attr(opt, sym::VALUE)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| self.text_content(opt).trim().to_string());
                if opt_val == value || self.text_content(opt).trim() == value {
                    self.nodes[opt.index()].flags.insert(NodeFlags::SELECTED);
                } else {
                    self.nodes[opt.index()].flags.remove(NodeFlags::SELECTED);
                }
            }
        }
        self.form_values.insert(id, value);
    }

    pub fn set_checked(&mut self, id: NodeId, checked: bool) {
        if checked {
            self.nodes[id.index()].flags.insert(NodeFlags::CHECKED);
        } else {
            self.nodes[id.index()].flags.remove(NodeFlags::CHECKED);
        }
    }

    /// Selects a radio input, unchecking all other radio inputs with the same `name` in the same form/document.
    pub fn select_radio(&mut self, id: NodeId) {
        let name = self.get_attr(id, sym::NAME).map(|s| s.to_string());
        if let Some(group) = name {
            if !group.is_empty() {
                let scope = self
                    .ancestors(id)
                    .find(|&a| self.nodes[a.index()].tag == sym::FORM)
                    .unwrap_or(NodeId::DOCUMENT);
                let peers: Vec<NodeId> = self
                    .descendants(scope)
                    .filter(|&d| {
                        let dn = &self.nodes[d.index()];
                        dn.kind == NodeKind::Element
                            && dn.tag == sym::INPUT
                            && self
                                .get_attr(d, sym::TYPE)
                                .map(|t| t.eq_ignore_ascii_case("radio"))
                                .unwrap_or(false)
                            && self.get_attr(d, sym::NAME) == Some(group.as_str())
                    })
                    .collect();
                for peer in peers {
                    self.nodes[peer.index()].flags.remove(NodeFlags::CHECKED);
                }
            }
        }
        self.nodes[id.index()].flags.insert(NodeFlags::CHECKED);
    }

    pub fn is_checked(&self, id: NodeId) -> bool {
        self.nodes[id.index()].flags.contains(NodeFlags::CHECKED)
    }

    /// HTML5-compliant disabled check including ancestor `<fieldset disabled>` (excluding its first `<legend>`).
    pub fn is_disabled(&self, id: NodeId) -> bool {
        if self.nodes[id.index()].flags.contains(NodeFlags::DISABLED)
            || self.get_attr(id, sym::ARIA_DISABLED) == Some("true")
        {
            return true;
        }
        let mut prev_anc = id;
        for anc in self.ancestors(id) {
            let an = &self.nodes[anc.index()];
            if an.kind == NodeKind::Element
                && an.tag == sym::FIELDSET
                && an.flags.contains(NodeFlags::DISABLED)
            {
                let first_legend = self
                    .element_children(anc)
                    .find(|&c| self.nodes[c.index()].tag == sym::LEGEND);
                if first_legend != Some(prev_anc) {
                    return true;
                }
            }
            prev_anc = anc;
        }
        false
    }

    /// HTML `[inert]` check (element or any ancestor carries `inert`).
    pub fn is_inert(&self, id: NodeId) -> bool {
        if self.get_attr_str(id, "inert").is_some() {
            return true;
        }
        self.ancestors(id)
            .any(|a| self.nodes[a.index()].kind == NodeKind::Element && self.get_attr_str(a, "inert").is_some())
    }

    pub fn focus(&mut self, id: NodeId) {
        if let Some(prev) = self.focused_node {
            if let Some(n) = self.nodes.get_mut(prev.index()) {
                n.flags.remove(NodeFlags::FOCUSED);
            }
        }
        self.focused_node = Some(id);
        if let Some(n) = self.nodes.get_mut(id.index()) {
            n.flags.insert(NodeFlags::FOCUSED);
        }
    }

    pub fn children(&self, parent: NodeId) -> ChildrenIter<'_> {
        ChildrenIter {
            doc: self,
            next: self.nodes[parent.index()].first_child,
        }
    }

    pub fn element_children(&self, parent: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children(parent)
            .filter(|&id| self.nodes[id.index()].kind == NodeKind::Element)
    }

    pub fn descendants(&self, root: NodeId) -> DescendantsIter<'_> {
        DescendantsIter {
            doc: self,
            root,
            cur: self.nodes[root.index()].first_child,
        }
    }

    pub fn ancestors(&self, node: NodeId) -> AncestorsIter<'_> {
        AncestorsIter {
            doc: self,
            cur: self.nodes[node.index()].parent,
        }
    }

    pub fn text_content(&self, root: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(root, &mut out, false, 0);
        out
    }

    /// Rendered text excluding `<script>`, `<style>`, `<noscript>`, `<template>`, and `[hidden]`.
    pub fn inner_text(&self, root: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(root, &mut out, true, 0);
        collapse_whitespace(&out)
    }

    fn collect_text(&self, id: NodeId, out: &mut String, skip_non_rendered: bool, depth: usize) {
        if depth > 128 {
            return;
        }
        let n = &self.nodes[id.index()];
        match n.kind {
            NodeKind::Text => {
                out.push_str(self.slab_str(n.text_start, n.text_len));
            }
            NodeKind::Element => {
                if skip_non_rendered
                    && (n.flags.contains(NodeFlags::HIDDEN)
                        || matches!(
                            n.tag,
                            sym::SCRIPT | sym::STYLE | sym::NOSCRIPT | sym::TEMPLATE
                        ))
                {
                    return;
                }
                if skip_non_rendered && n.tag == sym::BR {
                    out.push('\n');
                    return;
                }
                let is_block = is_block_tag(n.tag);
                if skip_non_rendered && is_block && !out.is_empty() && !out.ends_with('\n') {
                    out.push(' ');
                }
                for child in self.children(id) {
                    self.collect_text(child, out, skip_non_rendered, depth + 1);
                }
                if skip_non_rendered && is_block && !out.ends_with('\n') {
                    out.push(' ');
                }
            }
            NodeKind::Document => {
                for child in self.children(id) {
                    self.collect_text(child, out, skip_non_rendered, depth + 1);
                }
            }
            _ => {}
        }
    }

    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        if self.nodes[id.index()].kind == NodeKind::Text {
            self.set_node_text(id, text);
            return;
        }
        self.remove_all_children(id);
        if !text.is_empty() {
            let t = self.create_text(text);
            self.append_child(id, t);
        }
    }

    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        for child in self.children(id) {
            self.serialize_node(child, &mut out, 0);
        }
        out
    }

    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize_node(id, &mut out, 0);
        out
    }

    pub fn set_inner_html(&mut self, id: NodeId, html: &str) {
        self.remove_all_children(id);
        let frag = crate::parser::parse_fragment(html);
        self.import_children_from(&frag, frag.root(), id, 0);
    }

    pub fn set_outer_html(&mut self, id: NodeId, html: &str) {
        let Some(parent) = self.nodes.get(id.index()).and_then(|n| n.parent) else {
            self.set_inner_html(id, html);
            return;
        };
        let frag = crate::parser::parse_fragment(html);
        for src_child in frag.children(frag.root()) {
            if let Some(new_id) = self.import_node_from(&frag, src_child, 0) {
                self.insert_before(parent, new_id, Some(id));
            }
        }
        self.detach_node(id);
    }

    pub fn insert_adjacent_html(&mut self, id: NodeId, position: &str, html: &str) -> bool {
        let Some(node) = self.nodes.get(id.index()) else {
            return false;
        };
        let pos_lower = position.to_ascii_lowercase();
        let frag = crate::parser::parse_fragment(html);
        match pos_lower.as_str() {
            "beforebegin" => {
                let Some(parent) = node.parent else {
                    return false;
                };
                for src_child in frag.children(frag.root()) {
                    if let Some(new_id) = self.import_node_from(&frag, src_child, 0) {
                        self.insert_before(parent, new_id, Some(id));
                    }
                }
                true
            }
            "afterbegin" => {
                let first = node.first_child;
                let imported: Vec<NodeId> = frag
                    .children(frag.root())
                    .filter_map(|c| self.import_node_from(&frag, c, 0))
                    .collect();
                for new_id in imported {
                    self.insert_before(id, new_id, first);
                }
                true
            }
            "beforeend" => {
                self.import_children_from(&frag, frag.root(), id, 0);
                true
            }
            "afterend" => {
                let Some(parent) = node.parent else {
                    return false;
                };
                let next = node.next_sibling;
                for src_child in frag.children(frag.root()) {
                    if let Some(new_id) = self.import_node_from(&frag, src_child, 0) {
                        self.insert_before(parent, new_id, next);
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn import_node_from(&mut self, src: &Document, src_id: NodeId, depth: usize) -> Option<NodeId> {
        if depth > 128 {
            return None;
        }
        let n = src.node(src_id);
        match n.kind {
            NodeKind::Element => {
                let attrs: Vec<(Sym, String)> = src
                    .attrs_iter(src_id)
                    .map(|(k, v)| (k, v.to_string()))
                    .collect();
                let el = self.create_element_with_attrs(n.tag, &attrs);
                self.import_children_from(src, src_id, el, depth + 1);
                Some(el)
            }
            NodeKind::Text => Some(self.create_text(src.node_text(src_id))),
            NodeKind::Comment => Some(self.create_comment(src.node_text(src_id))),
            NodeKind::Doctype => Some(self.create_doctype(src.node_text(src_id))),
            NodeKind::Document => None,
        }
    }

    fn import_children_from(
        &mut self,
        src: &Document,
        src_parent: NodeId,
        dst_parent: NodeId,
        depth: usize,
    ) {
        if depth > 128 {
            return;
        }
        for src_child in src.children(src_parent) {
            if let Some(new_id) = self.import_node_from(src, src_child, depth) {
                self.append_child(dst_parent, new_id);
            }
        }
    }

    fn serialize_node(&self, id: NodeId, out: &mut String, depth: usize) {
        if depth > 128 {
            return;
        }
        let n = &self.nodes[id.index()];
        match n.kind {
            NodeKind::Document => {
                for c in self.children(id) {
                    self.serialize_node(c, out, depth + 1);
                }
            }
            NodeKind::Doctype => {
                out.push_str("<!DOCTYPE ");
                let name = self.slab_str(n.text_start, n.text_len);
                out.push_str(if name.is_empty() { "html" } else { name });
                out.push('>');
            }
            NodeKind::Comment => {
                out.push_str("<!--");
                out.push_str(self.slab_str(n.text_start, n.text_len));
                out.push_str("-->");
            }
            NodeKind::Text => {
                let raw = self.slab_str(n.text_start, n.text_len);
                let parent_raw = n
                    .parent
                    .map(|p| matches!(self.nodes[p.index()].tag, sym::SCRIPT | sym::STYLE))
                    .unwrap_or(false);
                if parent_raw {
                    out.push_str(raw);
                } else {
                    out.push_str(&escape_html_text(raw));
                }
            }
            NodeKind::Element => {
                let tag = n.tag.as_str();
                out.push('<');
                out.push_str(tag);
                for (name, val) in self.attrs_iter(id) {
                    out.push(' ');
                    out.push_str(name.as_str());
                    out.push_str("=\"");
                    out.push_str(&escape_html_attr(val));
                    out.push('"');
                }
                out.push('>');
                if !is_void_tag(n.tag) {
                    for c in self.children(id) {
                        self.serialize_node(c, out, depth + 1);
                    }
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
            }
        }
    }

    pub fn document_element(&self) -> Option<NodeId> {
        self.element_children(NodeId::DOCUMENT)
            .find(|&id| self.nodes[id.index()].tag == sym::HTML)
            .or_else(|| self.element_children(NodeId::DOCUMENT).next())
    }

    pub fn head(&self) -> Option<NodeId> {
        let html = self.document_element()?;
        self.element_children(html)
            .find(|&id| self.nodes[id.index()].tag == sym::HEAD)
    }

    pub fn body(&self) -> Option<NodeId> {
        let html = self.document_element()?;
        self.element_children(html)
            .find(|&id| self.nodes[id.index()].tag == sym::BODY)
            .or(Some(html))
    }

    pub fn title(&self) -> String {
        for id in self.descendants(NodeId::DOCUMENT) {
            let n = &self.nodes[id.index()];
            if n.kind == NodeKind::Element && n.tag == sym::TITLE {
                return collapse_whitespace(&self.text_content(id));
            }
        }
        String::new()
    }

    pub fn set_title(&mut self, title: &str) {
        for id in self.descendants(NodeId::DOCUMENT) {
            if self.nodes[id.index()].kind == NodeKind::Element
                && self.nodes[id.index()].tag == sym::TITLE
            {
                self.set_text_content(id, title);
                return;
            }
        }
        if let Some(head) = self.head() {
            let t = self.create_element(sym::TITLE);
            let txt = self.create_text(title);
            self.append_child(t, txt);
            self.append_child(head, t);
        }
    }

    pub fn base_href(&self) -> Option<&str> {
        for id in self.descendants(NodeId::DOCUMENT) {
            let n = &self.nodes[id.index()];
            if n.kind == NodeKind::Element && n.tag == sym::BASE {
                if let Some(href) = self.get_attr(id, sym::HREF) {
                    return Some(href);
                }
            }
        }
        None
    }

    pub fn get_element_by_id(&self, target_id: &str) -> Option<NodeId> {
        self.descendants(NodeId::DOCUMENT).find(|&id| {
            self.nodes[id.index()].kind == NodeKind::Element && self.id_attr(id) == Some(target_id)
        })
    }

    /// Reclaims excess Vec/String slack capacity when transitioning a tab to Warm tier.
    pub fn shrink_to_fit(&mut self) {
        self.nodes.shrink_to_fit();
        self.attrs.shrink_to_fit();
        self.text_slab.shrink_to_fit();
        self.form_values.shrink_to_fit();
    }

    /// Exact heap memory consumed by this DOM document.
    pub fn memory_bytes(&self) -> usize {
        self.nodes.capacity() * std::mem::size_of::<Node>()
            + self.attrs.capacity() * std::mem::size_of::<Attr>()
            + self.text_slab.capacity()
            + self.form_values.capacity() * 40
            + self.form_values.values().map(|v| v.capacity()).sum::<usize>()
    }
}

pub struct ChildrenIter<'a> {
    doc: &'a Document,
    next: Option<NodeId>,
}

impl<'a> Iterator for ChildrenIter<'a> {
    type Item = NodeId;
    #[inline]
    fn next(&mut self) -> Option<NodeId> {
        let cur = self.next?;
        self.next = self.doc.nodes[cur.index()].next_sibling;
        Some(cur)
    }
}

pub struct AncestorsIter<'a> {
    doc: &'a Document,
    cur: Option<NodeId>,
}

impl<'a> Iterator for AncestorsIter<'a> {
    type Item = NodeId;
    #[inline]
    fn next(&mut self) -> Option<NodeId> {
        let id = self.cur?;
        self.cur = self.doc.nodes[id.index()].parent;
        Some(id)
    }
}

pub struct DescendantsIter<'a> {
    doc: &'a Document,
    root: NodeId,
    cur: Option<NodeId>,
}

impl<'a> Iterator for DescendantsIter<'a> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.cur?;
        let node = &self.doc.nodes[id.index()];
        if let Some(first) = node.first_child {
            self.cur = Some(first);
        } else if let Some(sib) = node.next_sibling {
            self.cur = Some(sib);
        } else {
            let mut p = node.parent;
            self.cur = None;
            while let Some(parent) = p {
                if parent == self.root {
                    break;
                }
                if let Some(sib) = self.doc.nodes[parent.index()].next_sibling {
                    self.cur = Some(sib);
                    break;
                }
                p = self.doc.nodes[parent.index()].parent;
            }
        }
        Some(id)
    }
}

#[inline]
pub fn is_void_tag(tag: Sym) -> bool {
    matches!(
        tag,
        sym::AREA
            | sym::BASE
            | sym::BR
            | sym::COL
            | sym::EMBED
            | sym::HR
            | sym::IMG
            | sym::INPUT
            | sym::LINK
            | sym::META
            | sym::PARAM
            | sym::SOURCE
            | sym::TRACK
            | sym::WBR
    )
}

#[inline]
pub fn is_block_tag(tag: Sym) -> bool {
    matches!(
        tag,
        sym::DIV
            | sym::P
            | sym::H1
            | sym::H2
            | sym::H3
            | sym::H4
            | sym::H5
            | sym::H6
            | sym::SECTION
            | sym::ARTICLE
            | sym::HEADER
            | sym::FOOTER
            | sym::MAIN
            | sym::NAV
            | sym::ASIDE
            | sym::UL
            | sym::OL
            | sym::LI
            | sym::TABLE
            | sym::TR
            | sym::BLOCKQUOTE
            | sym::PRE
            | sym::FORM
            | sym::FIELDSET
            | sym::HR
            | sym::FIGURE
            | sym::FIGCAPTION
            | sym::DIALOG
            | sym::DETAILS
            | sym::SUMMARY
    )
}

pub fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::parser::parse_html;

    #[test]
    fn outer_html_and_insert_adjacent_html_work_accurately() {
        let mut doc = parse_html("<html><body><div id='box'><span id='mid'>M</span></div></body></html>");
        let mid = doc.get_element_by_id("mid").unwrap();
        assert!(doc.insert_adjacent_html(mid, "beforebegin", "<p>B</p>"));
        assert!(doc.insert_adjacent_html(mid, "afterbegin", "<em>S</em>"));
        assert!(doc.insert_adjacent_html(mid, "beforeend", "<strong>E</strong>"));
        assert!(doc.insert_adjacent_html(mid, "afterend", "<u>A</u>"));
        assert!(!doc.insert_adjacent_html(mid, "invalid", "<i>X</i>"));

        let box_el = doc.get_element_by_id("box").unwrap();
        assert_eq!(
            doc.inner_html(box_el),
            "<p>B</p><span id=\"mid\"><em>S</em>M<strong>E</strong></span><u>A</u>"
        );

        doc.set_outer_html(mid, "<section>Replaced</section><b>Two</b>");
        assert!(doc.get_element_by_id("mid").is_none());
        assert_eq!(
            doc.inner_html(box_el),
            "<p>B</p><section>Replaced</section><b>Two</b><u>A</u>"
        );
    }
}
