use crate::css::{parse_inline_style, Declaration, Stylesheet};
use crate::selector::{matches_complex, Specificity};
use nero_core::{sym, Viewport};
use nero_dom::{Document, NodeFlags, NodeId, NodeKind};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
    Table,
    TableRow,
    TableCell,
    ListItem,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Visibility {
    Visible,
    Hidden,
    Collapse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Color = Color { r: 17, g: 24, b: 39, a: 255 };
    pub const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };
    pub const LINK_BLUE: Color = Color { r: 26, g: 115, b: 232, a: 255 };

    pub fn to_css_string(self) -> String {
        if self.a == 255 {
            format!("rgb({}, {}, {})", self.r, self.g, self.b)
        } else {
            format!(
                "rgba({}, {}, {}, {:.2})",
                self.r,
                self.g,
                self.b,
                self.a as f32 / 255.0
            )
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputedStyle {
    pub display: Display,
    pub visibility: Visibility,
    pub position: Position,
    pub opacity: f32,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub margin: Edges,
    pub padding: Edges,
    pub border_width: Edges,
    pub font_size: f32,
    pub font_weight: u16,
    pub line_height: f32,
    pub color: Color,
    pub background_color: Color,
    pub z_index: i32,
    pub flex_row: bool,
    pub top: Option<f32>,
    pub left: Option<f32>,
    pub pointer_events_none: bool,
    pub cursor: String,
    pub overflow_hidden: bool,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: Display::Inline,
            visibility: Visibility::Visible,
            position: Position::Static,
            opacity: 1.0,
            width: None,
            height: None,
            margin: Edges::default(),
            padding: Edges::default(),
            border_width: Edges::default(),
            font_size: 16.0,
            font_weight: 400,
            line_height: 22.0,
            color: Color::BLACK,
            background_color: Color::TRANSPARENT,
            z_index: 0,
            flex_row: true,
            top: None,
            left: None,
            pointer_events_none: false,
            cursor: "auto".into(),
            overflow_hidden: false,
        }
    }
}

impl ComputedStyle {
    /// Emits CDP `CSS.getComputedStyleForNode` property list.
    pub fn to_cdp_properties(&self) -> Vec<(String, String)> {
        vec![
            ("display".into(), format!("{:?}", self.display).to_ascii_lowercase()),
            ("visibility".into(), format!("{:?}", self.visibility).to_ascii_lowercase()),
            ("position".into(), format!("{:?}", self.position).to_ascii_lowercase()),
            ("opacity".into(), format!("{}", self.opacity)),
            ("font-size".into(), format!("{}px", self.font_size)),
            ("font-weight".into(), format!("{}", self.font_weight)),
            ("line-height".into(), format!("{}px", self.line_height)),
            ("color".into(), self.color.to_css_string()),
            ("background-color".into(), self.background_color.to_css_string()),
            ("z-index".into(), format!("{}", self.z_index)),
            ("cursor".into(), self.cursor.clone()),
        ]
    }
}

/// Global content-addressed CSS stylesheet cache shared across all tabs.
/// When 5,000 tabs load the same stylesheet, it is parsed and stored ONCE in RAM.
#[derive(Default)]
pub struct SharedStylesheetCache {
    map: RwLock<HashMap<[u8; 32], Arc<Stylesheet>>>,
}

impl SharedStylesheetCache {
    pub fn global() -> &'static Self {
        static CACHE: OnceLock<SharedStylesheetCache> = OnceLock::new();
        CACHE.get_or_init(SharedStylesheetCache::default)
    }

    pub fn get_or_parse(&self, css: &str) -> Arc<Stylesheet> {
        let hash: [u8; 32] = Sha256::digest(css.as_bytes()).into();
        if let Some(existing) = self.map.read().get(&hash) {
            return Arc::clone(existing);
        }
        let parsed = Arc::new(Stylesheet::parse(css));
        let mut guard = self.map.write();
        // Bound global cache to 1024 unique stylesheets (~20 MB worst case)
        if guard.len() > 1024 {
            guard.clear();
        }
        guard.entry(hash).or_insert_with(|| Arc::clone(&parsed));
        parsed
    }

    pub fn len(&self) -> usize {
        self.map.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub struct StyleTree {
    styles: HashMap<NodeId, ComputedStyle>,
}

impl StyleTree {
    pub fn get(&self, id: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(&id)
    }

    pub fn memory_bytes(&self) -> usize {
        self.styles.capacity() * (std::mem::size_of::<NodeId>() + std::mem::size_of::<ComputedStyle>() + 16)
    }
}

pub struct StyleEngine;

impl StyleEngine {
    pub fn compute(
        doc: &Document,
        external_sheets: &[Arc<Stylesheet>],
        viewport: Viewport,
    ) -> StyleTree {
        let mut sheets: Vec<Arc<Stylesheet>> = Vec::with_capacity(external_sheets.len() + 4);
        sheets.extend(external_sheets.iter().cloned());

        // Extract `<style>` elements and deduplicate through the global cache
        for id in doc.descendants(doc.root()) {
            let n = doc.node(id);
            if n.kind == NodeKind::Element && n.tag == sym::STYLE {
                let css = doc.text_content(id);
                if !css.trim().is_empty() {
                    sheets.push(SharedStylesheetCache::global().get_or_parse(&css));
                }
            }
        }

        let mut styles = HashMap::with_capacity(doc.node_count() / 2);
        Self::compute_recursive(doc, doc.root(), None, &sheets, viewport, &mut styles, 0);
        StyleTree { styles }
    }

    fn compute_recursive(
        doc: &Document,
        id: NodeId,
        parent_style: Option<&ComputedStyle>,
        sheets: &[Arc<Stylesheet>],
        viewport: Viewport,
        out: &mut HashMap<NodeId, ComputedStyle>,
        depth: usize,
    ) {
        if depth > 128 {
            return;
        }
        let node = doc.node(id);
        let current_style = if node.kind == NodeKind::Element {
            let mut st = default_ua_style(doc, id, parent_style);

            // Collect matched author rules with specificity ordering
            let mut matched: Vec<(Specificity, usize, &Declaration)> = Vec::new();
            let mut order = 0usize;
            for sheet in sheets {
                for rule in &sheet.rules {
                    if let Some(mc) = &rule.media {
                        if !mc.matches(viewport) {
                            continue;
                        }
                    }
                    let mut best_spec: Option<Specificity> = None;
                    for sel in &rule.selectors.selectors {
                        if matches_complex(doc, id, sel) {
                            best_spec = Some(match best_spec {
                                Some(prev) if prev >= sel.specificity => prev,
                                _ => sel.specificity,
                            });
                        }
                    }
                    if let Some(spec) = best_spec {
                        for decl in &rule.declarations {
                            matched.push((spec, order, decl));
                            order += 1;
                        }
                    }
                }
            }
            matched.sort_by_key(|(spec, ord, decl)| (decl.important, *spec, *ord));

            for (_, _, decl) in matched {
                apply_declaration(&mut st, decl, viewport);
            }

            // Inline `style="..."` attribute overrides normal author rules
            if let Some(inline) = doc.get_attr(id, sym::STYLE) {
                let mut decls = parse_inline_style(inline);
                decls.sort_by_key(|d| d.important);
                for decl in &decls {
                    apply_declaration(&mut st, decl, viewport);
                }
            }

            // HTML `[hidden]` attribute behaves like `display: none` unless overridden
            if node.flags.contains(NodeFlags::HIDDEN) && doc.get_attr(id, sym::STYLE).is_none() {
                st.display = Display::None;
            }

            out.insert(id, st.clone());
            Some(st)
        } else {
            parent_style.cloned()
        };

        // Short-circuit subtrees with `display: none` to skip wasted work
        if current_style
            .as_ref()
            .map(|s| s.display == Display::None)
            .unwrap_or(false)
        {
            return;
        }

        for child in doc.children(id) {
            Self::compute_recursive(
                doc,
                child,
                current_style.as_ref(),
                sheets,
                viewport,
                out,
                depth + 1,
            );
        }
    }
}

fn default_ua_style(doc: &Document, id: NodeId, parent: Option<&ComputedStyle>) -> ComputedStyle {
    let tag = doc.node(id).tag;
    let mut st = ComputedStyle::default();

    // Inherited properties from parent
    if let Some(p) = parent {
        st.color = p.color;
        st.font_size = p.font_size;
        st.font_weight = p.font_weight;
        st.line_height = p.line_height;
        st.visibility = p.visibility;
        st.cursor = p.cursor.clone();
    }

    // Blink/Chromium default html.css user-agent styles
    st.display = match tag {
        sym::HEAD | sym::TITLE | sym::META | sym::LINK | sym::STYLE | sym::SCRIPT
        | sym::NOSCRIPT | sym::TEMPLATE | sym::BASE => Display::None,
        sym::HTML
        | sym::BODY
        | sym::DIV
        | sym::P
        | sym::SECTION
        | sym::ARTICLE
        | sym::HEADER
        | sym::FOOTER
        | sym::MAIN
        | sym::NAV
        | sym::ASIDE
        | sym::UL
        | sym::OL
        | sym::FORM
        | sym::FIELDSET
        | sym::PRE
        | sym::BLOCKQUOTE
        | sym::HR
        | sym::FIGURE
        | sym::FIGCAPTION
        | sym::DETAILS
        | sym::SUMMARY
        | sym::H1
        | sym::H2
        | sym::H3
        | sym::H4
        | sym::H5
        | sym::H6 => Display::Block,
        sym::LI => Display::ListItem,
        sym::TABLE => Display::Table,
        sym::TR => Display::TableRow,
        sym::TD | sym::TH => Display::TableCell,
        sym::INPUT | sym::BUTTON | sym::SELECT | sym::TEXTAREA | sym::IMG => Display::InlineBlock,
        sym::DIALOG => {
            if doc.node(id).flags.contains(NodeFlags::OPEN) {
                Display::Block
            } else {
                Display::None
            }
        }
        _ => Display::Inline,
    };

    if tag == sym::INPUT && doc.get_attr(id, sym::TYPE).map(|t| t.eq_ignore_ascii_case("hidden")).unwrap_or(false) {
        st.display = Display::None;
    }

    match tag {
        sym::BODY => {
            st.margin = Edges { top: 8.0, right: 8.0, bottom: 8.0, left: 8.0 };
            st.background_color = Color::WHITE;
        }
        sym::H1 => {
            st.font_size = 32.0;
            st.font_weight = 700;
            st.line_height = 40.0;
            st.margin = Edges { top: 16.0, right: 0.0, bottom: 12.0, left: 0.0 };
        }
        sym::H2 => {
            st.font_size = 24.0;
            st.font_weight = 700;
            st.line_height = 32.0;
            st.margin = Edges { top: 14.0, right: 0.0, bottom: 10.0, left: 0.0 };
        }
        sym::H3 => {
            st.font_size = 18.72;
            st.font_weight = 700;
            st.line_height = 26.0;
            st.margin = Edges { top: 12.0, right: 0.0, bottom: 8.0, left: 0.0 };
        }
        sym::P => {
            st.margin = Edges { top: 8.0, right: 0.0, bottom: 8.0, left: 0.0 };
        }
        sym::A => {
            st.color = Color::LINK_BLUE;
            st.cursor = "pointer".into();
        }
        sym::BUTTON => {
            st.padding = Edges { top: 6.0, right: 12.0, bottom: 6.0, left: 12.0 };
            st.border_width = Edges { top: 1.0, right: 1.0, bottom: 1.0, left: 1.0 };
            st.background_color = Color { r: 240, g: 240, b: 245, a: 255 };
            st.cursor = "pointer".into();
        }
        sym::INPUT | sym::TEXTAREA | sym::SELECT => {
            st.padding = Edges { top: 6.0, right: 8.0, bottom: 6.0, left: 8.0 };
            st.border_width = Edges { top: 1.0, right: 1.0, bottom: 1.0, left: 1.0 };
            st.background_color = Color::WHITE;
        }
        sym::STRONG | sym::B | sym::TH => {
            st.font_weight = 700;
        }
        _ => {}
    }

    st
}

fn apply_declaration(st: &mut ComputedStyle, decl: &Declaration, vp: Viewport) {
    let v = decl.value.trim().to_ascii_lowercase();
    match decl.property.as_str() {
        "display" => {
            st.display = match v.as_str() {
                "none" => Display::None,
                "block" | "flow-root" => Display::Block,
                "inline" => Display::Inline,
                "inline-block" | "inline-flex" => Display::InlineBlock,
                "flex" => Display::Flex,
                "grid" => Display::Grid,
                "table" => Display::Table,
                "table-row" => Display::TableRow,
                "table-cell" => Display::TableCell,
                "list-item" => Display::ListItem,
                _ => st.display,
            };
        }
        "visibility" => {
            st.visibility = match v.as_str() {
                "hidden" => Visibility::Hidden,
                "collapse" => Visibility::Collapse,
                "visible" => Visibility::Visible,
                _ => st.visibility,
            };
        }
        "position" => {
            st.position = match v.as_str() {
                "relative" => Position::Relative,
                "absolute" => Position::Absolute,
                "fixed" => Position::Fixed,
                "sticky" => Position::Sticky,
                "static" => Position::Static,
                _ => st.position,
            };
        }
        "opacity" => {
            if let Ok(o) = v.parse::<f32>() {
                st.opacity = o.clamp(0.0, 1.0);
            }
        }
        "width" => st.width = parse_length(&v, vp.width as f32, st.font_size),
        "height" => st.height = parse_length(&v, vp.height as f32, st.font_size),
        "top" => st.top = parse_length(&v, vp.height as f32, st.font_size),
        "left" => st.left = parse_length(&v, vp.width as f32, st.font_size),
        "font-size" => {
            if let Some(px) = parse_length(&v, 16.0, st.font_size) {
                st.font_size = px.clamp(6.0, 144.0);
                st.line_height = st.font_size * 1.35;
            }
        }
        "font-weight" => {
            st.font_weight = match v.as_str() {
                "bold" | "bolder" => 700,
                "normal" => 400,
                "lighter" => 300,
                other => other.parse().unwrap_or(st.font_weight),
            };
        }
        "margin" => {
            if let Some(e) = parse_edges(&v, vp.width as f32, st.font_size) {
                st.margin = e;
            }
        }
        "padding" => {
            if let Some(e) = parse_edges(&v, vp.width as f32, st.font_size) {
                st.padding = e;
            }
        }
        "color" => {
            if let Some(c) = parse_color(&v) {
                st.color = c;
            }
        }
        "background" | "background-color" => {
            if let Some(c) = parse_color(&v) {
                st.background_color = c;
            }
        }
        "z-index" => {
            if let Ok(z) = v.parse::<i32>() {
                st.z_index = z;
            }
        }
        "flex-direction" => {
            st.flex_row = !v.starts_with("column");
        }
        "pointer-events" => {
            st.pointer_events_none = v == "none";
        }
        "cursor" => {
            st.cursor = v;
        }
        "overflow" => {
            st.overflow_hidden = v == "hidden" || v == "clip";
        }
        _ => {}
    }
}

fn parse_length(v: &str, basis: f32, font_size: f32) -> Option<f32> {
    if v == "0" {
        return Some(0.0);
    }
    if v == "auto" {
        return None;
    }
    if let Some(px) = v.strip_suffix("px") {
        return px.trim().parse().ok();
    }
    if let Some(rem) = v.strip_suffix("rem") {
        return rem.trim().parse::<f32>().ok().map(|n| n * 16.0);
    }
    if let Some(em) = v.strip_suffix("em") {
        return em.trim().parse::<f32>().ok().map(|n| n * font_size);
    }
    if let Some(pct) = v.strip_suffix('%') {
        return pct.trim().parse::<f32>().ok().map(|n| basis * (n / 100.0));
    }
    if let Some(vw) = v.strip_suffix("vw") {
        return vw.trim().parse::<f32>().ok().map(|n| basis * (n / 100.0));
    }
    v.parse().ok()
}

fn parse_edges(v: &str, basis: f32, font_size: f32) -> Option<Edges> {
    let vals: Vec<f32> = v
        .split_ascii_whitespace()
        .filter_map(|t| parse_length(t, basis, font_size))
        .collect();
    match vals.as_slice() {
        [a] => Some(Edges { top: *a, right: *a, bottom: *a, left: *a }),
        [v, h] => Some(Edges { top: *v, right: *h, bottom: *v, left: *h }),
        [t, h, b] => Some(Edges { top: *t, right: *h, bottom: *b, left: *h }),
        [t, r, b, l, ..] => Some(Edges { top: *t, right: *r, bottom: *b, left: *l }),
        _ => None,
    }
}

pub fn parse_color(v: &str) -> Option<Color> {
    let trimmed = v.trim();
    if let Some(inner) = trimmed
        .strip_prefix("rgba(")
        .or_else(|| trimmed.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let nums: Vec<f32> = inner
            .split([',', '/', ' '])
            .filter(|t| !t.is_empty())
            .filter_map(|t| t.trim().parse::<f32>().ok())
            .collect();
        if nums.len() >= 3 {
            let a = if nums.len() >= 4 {
                if nums[3] <= 1.0 {
                    (nums[3].clamp(0.0, 1.0) * 255.0).round() as u8
                } else {
                    nums[3].clamp(0.0, 255.0) as u8
                }
            } else {
                255
            };
            return Some(Color {
                r: nums[0].clamp(0.0, 255.0) as u8,
                g: nums[1].clamp(0.0, 255.0) as u8,
                b: nums[2].clamp(0.0, 255.0) as u8,
                a,
            });
        }
    }
    let tok = trimmed.split_ascii_whitespace().next()?;
    if let Some(hex) = tok.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Color { r, g, b, a: 255 })
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Color { r, g, b, a: 255 })
            }
            _ => None,
        };
    }
    match tok {
        "white" => Some(Color::WHITE),
        "black" => Some(Color { r: 0, g: 0, b: 0, a: 255 }),
        "red" => Some(Color { r: 220, g: 38, b: 38, a: 255 }),
        "green" => Some(Color { r: 22, g: 163, b: 74, a: 255 }),
        "blue" => Some(Color { r: 37, g: 99, b: 235, a: 255 }),
        "gray" | "grey" => Some(Color { r: 107, g: 114, b: 128, a: 255 }),
        "transparent" => Some(Color::TRANSPARENT),
        _ => None,
    }
}
