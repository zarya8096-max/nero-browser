use crate::arena::{is_void_tag, Document, NodeFlags, NodeId, NodeKind};
use crate::entities::decode_entities;
use nero_core::{intern_lower, sym, Sym};

/// Parses a full HTML5 document into a compact flat Arena `Document`.
/// Handles malformed real-world HTML, auto-closing tags, rawtext `<script>`/`<style>`,
/// void elements, SVG self-closing tags, HTML5 entities, and implicit `<html>`/`<head>`/`<body>`.
pub fn parse_html(input: &str) -> Document {
    let est_nodes = (input.len() / 36).clamp(16, 65_536);
    let est_attrs = (input.len() / 48).clamp(16, 65_536);
    let mut builder = TreeBuilder::new(Document::with_capacity(est_nodes, est_attrs, input.len() / 2), false);
    builder.parse(input);
    builder.finish()
}

/// Parses an HTML fragment (e.g. for `element.innerHTML = ...`) without wrapping in `<html><body>`.
pub fn parse_fragment(input: &str) -> Document {
    let est_nodes = (input.len() / 36).clamp(8, 16_384);
    let mut builder = TreeBuilder::new(Document::with_capacity(est_nodes, est_nodes, input.len() / 2), true);
    builder.parse(input);
    builder.doc
}

struct TreeBuilder {
    doc: Document,
    stack: Vec<(NodeId, Sym)>,
    fragment: bool,
    in_svg: bool,
}

impl TreeBuilder {
    fn new(doc: Document, fragment: bool) -> Self {
        Self {
            doc,
            stack: vec![(NodeId::DOCUMENT, sym::EMPTY)],
            fragment,
            in_svg: false,
        }
    }

    #[inline]
    fn current(&self) -> NodeId {
        self.stack.last().map(|(id, _)| *id).unwrap_or(NodeId::DOCUMENT)
    }

    #[inline]
    fn current_tag(&self) -> Sym {
        self.stack.last().map(|(_, t)| *t).unwrap_or(sym::EMPTY)
    }

    fn parse(&mut self, input: &str) {
        let bytes = input.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;

        while i < len {
            // Fast scan to next '<' using SIMD-accelerated memchr
            if let Some(rel) = memchr::memchr(b'<', &bytes[i..]) {
                if rel > 0 {
                    let text = &input[i..i + rel];
                    self.emit_text(text);
                    i += rel;
                }
            } else {
                self.emit_text(&input[i..]);
                break;
            }

            // Now bytes[i] == b'<'
            if i + 1 >= len {
                self.emit_text("<");
                break;
            }

            let next = bytes[i + 1];

            // Comment or DOCTYPE or CDATA
            if next == b'!' {
                if input[i..].starts_with("<!--") {
                    let start = i + 4;
                    if let Some(end_rel) = input[start..].find("-->") {
                        // Store comments only if small or skip? Keep for fidelity (tiny in text_slab)
                        let comment = &input[start..start + end_rel];
                        let cid = self.doc.create_comment(comment);
                        let parent = self.current();
                        self.doc.append_child(parent, cid);
                        i = start + end_rel + 3;
                    } else {
                        let cid = self.doc.create_comment(&input[start..]);
                        let parent = self.current();
                        self.doc.append_child(parent, cid);
                        break;
                    }
                    continue;
                }

                if input[i..].len() >= 9 && input[i..i + 9].eq_ignore_ascii_case("<!doctype") {
                    let start = i + 9;
                    let end = memchr::memchr(b'>', &bytes[start..])
                        .map(|r| start + r)
                        .unwrap_or(len);
                    let content = input[start..end].trim();
                    let name = content.split_ascii_whitespace().next().unwrap_or("html");
                    let dt = self.doc.create_doctype(name);
                    self.doc.append_child(NodeId::DOCUMENT, dt);
                    i = (end + 1).min(len);
                    continue;
                }

                if input[i..].starts_with("<![CDATA[") {
                    let start = i + 9;
                    if let Some(end_rel) = input[start..].find("]]>") {
                        self.emit_raw_text(&input[start..start + end_rel]);
                        i = start + end_rel + 3;
                    } else {
                        self.emit_raw_text(&input[start..]);
                        break;
                    }
                    continue;
                }

                // Bogus comment
                let end = memchr::memchr(b'>', &bytes[i + 2..])
                    .map(|r| i + 2 + r + 1)
                    .unwrap_or(len);
                i = end;
                continue;
            }

            // Processing instruction `<?...>`
            if next == b'?' {
                let end = memchr::memchr(b'>', &bytes[i + 2..])
                    .map(|r| i + 2 + r + 1)
                    .unwrap_or(len);
                i = end;
                continue;
            }

            // End tag `</...>`
            if next == b'/' {
                let name_start = i + 2;
                let mut j = name_start;
                while j < len && is_tag_name_char(bytes[j]) {
                    j += 1;
                }
                let tag_name = &input[name_start..j];
                let close = memchr::memchr(b'>', &bytes[j..])
                    .map(|r| j + r + 1)
                    .unwrap_or(len);
                if !tag_name.is_empty() {
                    let tag = intern_lower(tag_name);
                    self.handle_end_tag(tag);
                }
                i = close;
                continue;
            }

            // Start tag `<tag ...>`
            if next.is_ascii_alphabetic() {
                let (tag, attrs, self_closing, next_pos) = parse_start_tag(input, i);
                i = next_pos;

                let is_rawtext = matches!(tag, sym::SCRIPT | sym::STYLE);
                let is_rcdata = matches!(tag, sym::TITLE | sym::TEXTAREA);

                self.handle_start_tag(tag, &attrs, self_closing);

                if !self_closing && (is_rawtext || is_rcdata) {
                    let raw_start = i;
                    let close_end = find_rawtext_close(input, raw_start, tag.as_str());
                    let (content_end, after_close) = match close_end {
                        Some((ce, ac)) => (ce, ac),
                        None => (len, len),
                    };
                    let raw = &input[raw_start..content_end];
                    if !raw.is_empty() {
                        if is_rcdata {
                            let decoded = decode_entities(raw);
                            self.emit_raw_text(&decoded);
                        } else {
                            self.emit_raw_text(raw);
                        }
                    }
                    if close_end.is_some() {
                        self.handle_end_tag(tag);
                    }
                    i = after_close;
                }
                continue;
            }

            // Literal '<' not starting a tag
            self.emit_text("<");
            i += 1;
        }
    }

    fn emit_text(&mut self, raw: &str) {
        if raw.is_empty() {
            return;
        }
        let decoded = decode_entities(raw);
        self.emit_raw_text(&decoded);
    }

    fn emit_raw_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // Coalesce adjacent text nodes to minimize arena entries
        let parent = self.current();
        if let Some(last) = self.doc.node(parent).last_child {
            if self.doc.node(last).kind == NodeKind::Text {
                let prev = self.doc.node_text(last).to_string();
                let mut combined = String::with_capacity(prev.len() + text.len());
                combined.push_str(&prev);
                combined.push_str(text);
                self.doc.set_node_text(last, &combined);
                return;
            }
        }
        let tid = self.doc.create_text(text);
        self.doc.append_child(parent, tid);
    }

    fn handle_start_tag(&mut self, tag: Sym, attrs: &[(Sym, String)], self_closing: bool) {
        // HTML5 implicit auto-closing rules
        self.apply_auto_close(tag);

        let id = self.doc.create_element_with_attrs(tag, attrs);
        if self.in_svg || tag == sym::SVG {
            self.doc.nodes[id.index()].flags.insert(NodeFlags::SVG);
        }

        let parent = self.current();
        self.doc.append_child(parent, id);

        let void = is_void_tag(tag) || (self_closing && (self.in_svg || tag == sym::SVG));
        if !void {
            if tag == sym::SVG {
                self.in_svg = true;
            }
            self.stack.push((id, tag));
        }
    }

    fn handle_end_tag(&mut self, tag: Sym) {
        if is_void_tag(tag) {
            return;
        }
        // Find matching tag in stack (bounded search prevents broken markup from nuking the whole document)
        if let Some(pos) = self.stack.iter().rposition(|&(_, t)| t == tag) {
            if pos == 0 {
                return;
            }
            // Don't pop past structural boundaries on stray close tags
            if matches!(tag, sym::DIV | sym::SPAN | sym::P | sym::A | sym::LI)
                && self.stack[pos + 1..].iter().any(|&(_, t)| matches!(t, sym::BODY | sym::HTML))
            {
                return;
            }
            self.stack.truncate(pos);
            if tag == sym::SVG {
                self.in_svg = self.stack.iter().any(|&(_, t)| t == sym::SVG);
            }
        }
    }

    fn apply_auto_close(&mut self, incoming: Sym) {
        let cur = self.current_tag();
        if cur == sym::P && closes_p(incoming) {
            self.pop_if(sym::P);
        } else if cur == sym::LI && incoming == sym::LI {
            self.pop_if(sym::LI);
        } else if matches!(cur, sym::DT | sym::DD) && matches!(incoming, sym::DT | sym::DD) {
            self.stack.pop();
        } else if cur == sym::OPTION && matches!(incoming, sym::OPTION | sym::OPTGROUP) {
            self.pop_if(sym::OPTION);
        } else if cur == sym::OPTGROUP && incoming == sym::OPTGROUP {
            self.pop_if(sym::OPTGROUP);
        } else if matches!(cur, sym::TD | sym::TH) && matches!(incoming, sym::TD | sym::TH | sym::TR) {
            self.stack.pop();
            if incoming == sym::TR {
                self.pop_if(sym::TR);
            }
        } else if cur == sym::TR && incoming == sym::TR {
            self.pop_if(sym::TR);
        } else if matches!(cur, sym::THEAD | sym::TBODY | sym::TFOOT)
            && matches!(incoming, sym::THEAD | sym::TBODY | sym::TFOOT)
        {
            self.stack.pop();
        } else if cur == sym::HEAD && matches!(incoming, sym::BODY | sym::DIV | sym::MAIN | sym::HEADER) {
            self.pop_if(sym::HEAD);
        }
    }

    fn pop_if(&mut self, tag: Sym) {
        if self.stack.len() > 1 && self.current_tag() == tag {
            self.stack.pop();
        }
    }

    fn finish(mut self) -> Document {
        if self.fragment {
            return self.doc;
        }
        // Ensure valid document structure (`<html>` + `<head>` + `<body>`) like Chromium Blink
        let has_html = self
            .doc
            .element_children(NodeId::DOCUMENT)
            .any(|id| self.doc.node(id).tag == sym::HTML);

        if !has_html {
            let existing: Vec<NodeId> = self
                .doc
                .children(NodeId::DOCUMENT)
                .filter(|&id| self.doc.node(id).kind != NodeKind::Doctype)
                .collect();
            let html = self.doc.create_element(sym::HTML);
            let head = self.doc.create_element(sym::HEAD);
            let body = self.doc.create_element(sym::BODY);
            self.doc.append_child(NodeId::DOCUMENT, html);
            self.doc.append_child(html, head);
            self.doc.append_child(html, body);
            for child in existing {
                let tag = self.doc.node(child).tag;
                if matches!(tag, sym::TITLE | sym::META | sym::LINK | sym::BASE | sym::STYLE) {
                    self.doc.append_child(head, child);
                } else {
                    self.doc.append_child(body, child);
                }
            }
        } else if let Some(html) = self.doc.document_element() {
            if self.doc.head().is_none() {
                let head = self.doc.create_element(sym::HEAD);
                let first = self.doc.node(html).first_child;
                self.doc.insert_before(html, head, first);
            }
            if self.doc.element_children(html).all(|id| self.doc.node(id).tag != sym::BODY) {
                let body = self.doc.create_element(sym::BODY);
                let movable: Vec<NodeId> = self
                    .doc
                    .children(html)
                    .filter(|&id| self.doc.node(id).tag != sym::HEAD)
                    .collect();
                self.doc.append_child(html, body);
                for c in movable {
                    self.doc.append_child(body, c);
                }
            }
        }

        self.doc
    }
}

fn parse_start_tag(input: &str, start: usize) -> (Sym, Vec<(Sym, String)>, bool, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = start + 1;

    let name_start = i;
    while i < len && is_tag_name_char(bytes[i]) {
        i += 1;
    }
    let tag = intern_lower(&input[name_start..i]);
    let mut attrs = Vec::new();
    let mut self_closing = false;

    while i < len {
        // Skip whitespace
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        if bytes[i] == b'>' {
            i += 1;
            break;
        }
        if bytes[i] == b'/' {
            if i + 1 < len && bytes[i + 1] == b'>' {
                self_closing = true;
                i += 2;
                break;
            }
            i += 1;
            continue;
        }

        // Attribute name
        let an_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == an_start {
            i += 1;
            continue;
        }
        let attr_name = intern_lower(&input[an_start..i]);

        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        let attr_val = if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let v_start = i;
                while i < len && bytes[i] != quote {
                    i += 1;
                }
                let raw = &input[v_start..i];
                if i < len && bytes[i] == quote {
                    i += 1;
                }
                decode_entities(raw).into_owned()
            } else {
                let v_start = i;
                while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                decode_entities(&input[v_start..i]).into_owned()
            }
        } else {
            String::new()
        };

        // Per HTML5 spec, duplicate attributes keep the first occurrence
        if !attrs.iter().any(|(n, _)| *n == attr_name) {
            attrs.push((attr_name, attr_val));
        }
    }

    (tag, attrs, self_closing, i)
}

fn find_rawtext_close(input: &str, start: usize, tag: &str) -> Option<(usize, usize)> {
    let bytes = input.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut pos = start;

    while pos < bytes.len() {
        let rel = memchr::memchr(b'<', &bytes[pos..])?;
        let idx = pos + rel;
        if idx + 2 + tag_bytes.len() <= bytes.len() && bytes[idx + 1] == b'/' {
            let cand = &bytes[idx + 2..idx + 2 + tag_bytes.len()];
            if cand.eq_ignore_ascii_case(tag_bytes) {
                let after = idx + 2 + tag_bytes.len();
                if after < bytes.len()
                    && (bytes[after] == b'>'
                        || bytes[after].is_ascii_whitespace()
                        || bytes[after] == b'/')
                {
                    let end = memchr::memchr(b'>', &bytes[after..])
                        .map(|r| after + r + 1)
                        .unwrap_or(bytes.len());
                    return Some((idx, end));
                }
            }
        }
        pos = idx + 1;
    }
    None
}

#[inline]
fn is_tag_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':')
}

#[inline]
fn closes_p(tag: Sym) -> bool {
    matches!(
        tag,
        sym::P
            | sym::DIV
            | sym::H1
            | sym::H2
            | sym::H3
            | sym::H4
            | sym::H5
            | sym::H6
            | sym::UL
            | sym::OL
            | sym::PRE
            | sym::BLOCKQUOTE
            | sym::TABLE
            | sym::SECTION
            | sym::ARTICLE
            | sym::HEADER
            | sym::FOOTER
            | sym::MAIN
            | sym::NAV
            | sym::ASIDE
            | sym::FORM
            | sym::HR
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_world_malformed_html() {
        let html = r#"<!DOCTYPE html>
        <html lang="en">
          <head><title>Nero &amp; Agents</title><style>body { color: #fff; }</style></head>
          <body>
            <p>First paragraph
            <p>Second paragraph
            <ul><li>One<li>Two<li>Three</ul>
            <script>if (a < b && c > d) { console.log("</div>"); }</script>
            <input type="text" name=q value="hello world" required>
          </body>
        </html>"#;

        let doc = parse_html(html);
        assert_eq!(doc.title(), "Nero & Agents");
        let mut p_count = 0;
        let mut li_count = 0;
        for id in doc.descendants(doc.root()) {
            let n = doc.node(id);
            if n.tag == sym::P {
                p_count += 1;
            }
            if n.tag == sym::LI {
                li_count += 1;
            }
        }
        assert_eq!(p_count, 2);
        assert_eq!(li_count, 3);
    }
}
