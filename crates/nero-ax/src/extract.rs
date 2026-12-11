use crate::axtree::AXTree;
use nero_core::sym;
use nero_dom::{Document, NodeFlags, NodeId, NodeKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeadingInfo {
    pub level: u8,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
    pub text: String,
    pub href: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormFieldInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
    pub tag: String,
    pub name: String,
    pub input_type: String,
    pub value: String,
    pub placeholder: String,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormInfo {
    pub id: String,
    pub action: String,
    pub method: String,
    pub fields: Vec<FormFieldInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableInfo {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageExtract {
    pub url: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    pub open_graph: HashMap<String, String>,
    pub twitter: HashMap<String, String>,
    pub json_ld: Vec<Value>,
    pub headings: Vec<HeadingInfo>,
    pub links: Vec<LinkInfo>,
    pub forms: Vec<FormInfo>,
    pub tables: Vec<TableInfo>,
    pub markdown: String,
}

/// Extracts rich structured intelligence (Markdown, OpenGraph, JSON-LD, forms, tables, links)
/// from any parsed tab for zero-boilerplate AI agent consumption.
pub fn extract_page(doc: &Document, ax: &AXTree, page_url: &str) -> PageExtract {
    let base = doc
        .base_href()
        .and_then(|b| Url::parse(b).ok())
        .or_else(|| Url::parse(page_url).ok());

    let lang = doc
        .document_element()
        .and_then(|h| doc.get_attr(h, sym::LANG))
        .map(|s| s.to_string());

    let mut canonical_url = None;
    let mut description = None;
    let mut open_graph = HashMap::new();
    let mut twitter = HashMap::new();
    let mut json_ld = Vec::new();
    let mut headings = Vec::new();
    let mut links = Vec::new();
    let mut forms = Vec::new();
    let mut tables = Vec::new();

    for id in doc.descendants(doc.root()) {
        let n = doc.node(id);
        if n.kind != NodeKind::Element {
            continue;
        }
        match n.tag {
            sym::LINK => {
                if doc.get_attr(id, sym::REL).map(|r| r.eq_ignore_ascii_case("canonical")).unwrap_or(false) {
                    if let Some(href) = doc.get_attr(id, sym::HREF) {
                        canonical_url = Some(resolve_url(&base, href));
                    }
                }
            }
            sym::META => {
                let content = doc.get_attr(id, sym::CONTENT).unwrap_or("").to_string();
                if let Some(name) = doc.get_attr(id, sym::NAME) {
                    let lower = name.to_ascii_lowercase();
                    if lower == "description" {
                        description = Some(content.clone());
                    } else if lower.starts_with("twitter:") {
                        twitter.insert(lower, content.clone());
                    }
                }
                if let Some(prop) = doc.get_attr(id, sym::PROPERTY) {
                    let lower = prop.to_ascii_lowercase();
                    if lower.starts_with("og:") {
                        open_graph.insert(lower, content);
                    }
                }
            }
            sym::SCRIPT => {
                if doc
                    .get_attr(id, sym::TYPE)
                    .map(|t| t.eq_ignore_ascii_case("application/ld+json"))
                    .unwrap_or(false)
                {
                    let raw = doc.text_content(id);
                    if let Ok(val) = serde_json::from_str::<Value>(raw.trim()) {
                        json_ld.push(val);
                    }
                }
            }
            sym::H1 | sym::H2 | sym::H3 | sym::H4 | sym::H5 | sym::H6 => {
                let level = match n.tag {
                    sym::H1 => 1,
                    sym::H2 => 2,
                    sym::H3 => 3,
                    sym::H4 => 4,
                    sym::H5 => 5,
                    _ => 6,
                };
                let text = doc.inner_text(id);
                if !text.is_empty() {
                    headings.push(HeadingInfo { level, text });
                }
            }
            sym::A => {
                if let Some(href) = doc.get_attr(id, sym::HREF) {
                    links.push(LinkInfo {
                        ref_id: ax.node_to_ref.get(&id).cloned(),
                        text: doc.inner_text(id),
                        href: resolve_url(&base, href),
                        rel: doc.get_attr(id, sym::REL).map(|s| s.to_string()),
                    });
                }
            }
            sym::FORM => {
                let mut fields = Vec::new();
                for d in doc.descendants(id) {
                    let dn = doc.node(d);
                    if dn.kind == NodeKind::Element
                        && matches!(dn.tag, sym::INPUT | sym::TEXTAREA | sym::SELECT)
                    {
                        fields.push(FormFieldInfo {
                            ref_id: ax.node_to_ref.get(&d).cloned(),
                            tag: dn.tag.as_str().to_string(),
                            name: doc.get_attr(d, sym::NAME).unwrap_or("").to_string(),
                            input_type: doc.get_attr(d, sym::TYPE).unwrap_or("text").to_string(),
                            value: doc.form_value(d),
                            placeholder: doc.get_attr(d, sym::PLACEHOLDER).unwrap_or("").to_string(),
                            required: doc.has_attr(d, sym::REQUIRED),
                        });
                    }
                }
                forms.push(FormInfo {
                    id: doc.id_attr(id).unwrap_or("").to_string(),
                    action: resolve_url(&base, doc.get_attr(id, sym::ACTION).unwrap_or("")),
                    method: doc
                        .get_attr(id, sym::METHOD)
                        .unwrap_or("GET")
                        .to_ascii_uppercase(),
                    fields,
                });
            }
            sym::TABLE => {
                let mut headers = Vec::new();
                let mut rows = Vec::new();
                for tr in doc.descendants(id) {
                    if doc.node(tr).tag != sym::TR {
                        continue;
                    }
                    let mut row = Vec::new();
                    let mut is_header_row = true;
                    for cell in doc.element_children(tr) {
                        let ct = doc.node(cell).tag;
                        if ct == sym::TH {
                            row.push(doc.inner_text(cell));
                        } else if ct == sym::TD {
                            is_header_row = false;
                            row.push(doc.inner_text(cell));
                        }
                    }
                    if !row.is_empty() {
                        if is_header_row && headers.is_empty() {
                            headers = row;
                        } else {
                            rows.push(row);
                        }
                    }
                }
                if !headers.is_empty() || !rows.is_empty() {
                    tables.push(TableInfo { headers, rows });
                }
            }
            _ => {}
        }
    }

    let markdown = document_to_markdown(doc, &base);

    PageExtract {
        url: page_url.to_string(),
        title: doc.title(),
        canonical_url,
        description,
        lang,
        open_graph,
        twitter,
        json_ld,
        headings,
        links,
        forms,
        tables,
        markdown,
    }
}

pub fn document_to_markdown(doc: &Document, base: &Option<Url>) -> String {
    let mut out = String::with_capacity(1024);
    let root = doc.body().unwrap_or_else(|| doc.root());
    render_md_node(doc, root, base, &mut out, 0);
    // Normalize excessive blank lines
    let mut clean = String::with_capacity(out.len());
    let mut blank_run = 0usize;
    for line in out.lines() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !clean.is_empty() {
                clean.push('\n');
            }
        } else {
            blank_run = 0;
            clean.push_str(trimmed);
            clean.push('\n');
        }
    }
    clean.trim().to_string()
}

fn render_md_node(doc: &Document, id: NodeId, base: &Option<Url>, out: &mut String, depth: usize) {
    if depth > 128 {
        return;
    }
    let n = doc.node(id);
    match n.kind {
        NodeKind::Text => {
            let t = doc.node_text(id);
            let collapsed: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
            if !collapsed.is_empty() {
                if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') && !out.ends_with('(') {
                    out.push(' ');
                }
                out.push_str(&collapsed);
            }
        }
        NodeKind::Element => {
            if n.flags.contains(NodeFlags::HIDDEN)
                || matches!(n.tag, sym::SCRIPT | sym::STYLE | sym::NOSCRIPT | sym::TEMPLATE | sym::SVG)
            {
                return;
            }
            match n.tag {
                sym::H1 => emit_heading(doc, id, "#", out),
                sym::H2 => emit_heading(doc, id, "##", out),
                sym::H3 => emit_heading(doc, id, "###", out),
                sym::H4 => emit_heading(doc, id, "####", out),
                sym::H5 => emit_heading(doc, id, "#####", out),
                sym::H6 => emit_heading(doc, id, "######", out),
                sym::P => {
                    out.push_str("\n\n");
                    for c in doc.children(id) {
                        render_md_node(doc, c, base, out, depth + 1);
                    }
                    out.push_str("\n\n");
                }
                sym::BR => out.push('\n'),
                sym::HR => out.push_str("\n---\n"),
                sym::LI => {
                    out.push_str("\n- ");
                    for c in doc.children(id) {
                        render_md_node(doc, c, base, out, depth + 1);
                    }
                }
                sym::A => {
                    let text = doc.inner_text(id);
                    if let Some(href) = doc.get_attr(id, sym::HREF) {
                        if !text.is_empty() {
                            out.push_str(&format!(" [{}]({})", text, resolve_url(base, href)));
                        }
                    } else if !text.is_empty() {
                        out.push(' ');
                        out.push_str(&text);
                    }
                }
                sym::CODE => {
                    let t = doc.text_content(id);
                    if !t.trim().is_empty() {
                        out.push_str(&format!(" `{}`", t.trim()));
                    }
                }
                sym::PRE => {
                    let t = doc.text_content(id);
                    out.push_str(&format!("\n```\n{}\n```\n", t.trim()));
                }
                sym::BLOCKQUOTE => {
                    let t = doc.inner_text(id);
                    if !t.is_empty() {
                        out.push_str(&format!("\n> {t}\n"));
                    }
                }
                sym::IMG => {
                    if let Some(alt) = doc.get_attr(id, sym::ALT) {
                        if !alt.trim().is_empty() {
                            out.push_str(&format!(" ![{}]", alt.trim()));
                        }
                    }
                }
                _ => {
                    let is_block = matches!(n.tag, sym::DIV | sym::SECTION | sym::ARTICLE | sym::MAIN | sym::TR);
                    if is_block {
                        out.push('\n');
                    }
                    for c in doc.children(id) {
                        render_md_node(doc, c, base, out, depth + 1);
                    }
                    if is_block {
                        out.push('\n');
                    }
                }
            }
        }
        _ => {}
    }
}

fn emit_heading(doc: &Document, id: NodeId, prefix: &str, out: &mut String) {
    let t = doc.inner_text(id);
    if !t.is_empty() {
        out.push_str(&format!("\n\n{prefix} {t}\n\n"));
    }
}

fn resolve_url(base: &Option<Url>, href: &str) -> String {
    if href.is_empty() {
        return base.as_ref().map(|u| u.to_string()).unwrap_or_default();
    }
    if let Some(b) = base {
        if let Ok(joined) = b.join(href) {
            return joined.to_string();
        }
    }
    href.to_string()
}
