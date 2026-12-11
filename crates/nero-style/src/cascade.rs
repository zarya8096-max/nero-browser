use crate::css::{parse_inline_style, Declaration, StyleRule, Stylesheet};
use crate::selector::{matches_complex, ComplexSelector, SimpleSelector, Specificity};
use nero_core::{sym, Sym, Viewport};
use nero_dom::{Document, NodeFlags, NodeId, NodeKind};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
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
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub min_height: Option<f32>,
    pub max_height: Option<f32>,
    pub box_sizing_border_box: bool,
    pub margin: Edges,
    pub padding: Edges,
    pub border_width: Edges,
    pub gap: f32,
    pub grid_columns: u16,
    pub font_size: f32,
    pub font_weight: u16,
    pub line_height: f32,
    pub color: Color,
    pub background_color: Color,
    pub z_index: i32,
    pub flex_row: bool,
    pub top: Option<f32>,
    pub left: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub pointer_events_none: bool,
    pub cursor: Cow<'static, str>,
    pub overflow_hidden: bool,
    /// True when clipped to zero area (e.g. Tailwind `.sr-only`): visually hidden, yet kept in AXTree.
    pub visually_hidden: bool,
    /// Inherited CSS custom properties (`--foo`), shared via Copy-on-Write `Arc` across descendants.
    #[serde(skip)]
    pub custom_props: Option<Arc<HashMap<String, String>>>,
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
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            box_sizing_border_box: false,
            margin: Edges::default(),
            padding: Edges::default(),
            border_width: Edges::default(),
            gap: 0.0,
            grid_columns: 1,
            font_size: 16.0,
            font_weight: 400,
            line_height: 22.0,
            color: Color::BLACK,
            background_color: Color::TRANSPARENT,
            z_index: 0,
            flex_row: true,
            top: None,
            left: None,
            right: None,
            bottom: None,
            pointer_events_none: false,
            cursor: Cow::Borrowed("auto"),
            overflow_hidden: false,
            visually_hidden: false,
            custom_props: None,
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
            (
                "box-sizing".into(),
                if self.box_sizing_border_box { "border-box" } else { "content-box" }.into(),
            ),
            ("font-size".into(), format!("{}px", self.font_size)),
            ("font-weight".into(), format!("{}", self.font_weight)),
            ("line-height".into(), format!("{}px", self.line_height)),
            ("color".into(), self.color.to_css_string()),
            ("background-color".into(), self.background_color.to_css_string()),
            ("z-index".into(), format!("{}", self.z_index)),
            ("cursor".into(), self.cursor.to_string()),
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

    pub fn clear(&self) {
        self.map.write().clear();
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

struct IndexedSelector<'a> {
    rule_order: usize,
    selector: &'a ComplexSelector,
    declarations: &'a [Declaration],
}

/// Blink/Stylo-style rightmost-selector hash index turning `O(nodes * rules)` cascade into `O(nodes)`.
struct RuleIndex<'a> {
    by_id: HashMap<&'a str, Vec<IndexedSelector<'a>>>,
    by_class: HashMap<&'a str, Vec<IndexedSelector<'a>>>,
    by_tag: HashMap<Sym, Vec<IndexedSelector<'a>>>,
    universal: Vec<IndexedSelector<'a>>,
}

impl<'a> RuleIndex<'a> {
    fn build(sheets: &'a [Arc<Stylesheet>], viewport: Viewport) -> Self {
        let mut idx = Self {
            by_id: HashMap::new(),
            by_class: HashMap::new(),
            by_tag: HashMap::new(),
            universal: Vec::new(),
        };
        let mut rule_order = 0usize;
        for sheet in sheets {
            for rule in &sheet.rules {
                if let Some(mc) = &rule.media {
                    if !mc.matches(viewport) {
                        continue;
                    }
                }
                for sel in &rule.selectors.selectors {
                    idx.insert(rule_order, sel, rule);
                }
                rule_order += 1;
            }
        }
        idx
    }

    fn insert(&mut self, rule_order: usize, sel: &'a ComplexSelector, rule: &'a StyleRule) {
        let entry = IndexedSelector {
            rule_order,
            selector: sel,
            declarations: &rule.declarations,
        };
        let Some((rightmost, _)) = sel.parts.first() else {
            self.universal.push(entry);
            return;
        };
        // Prefer most selective rightmost key: #id > .class > tag > universal
        for s in &rightmost.simple {
            if let SimpleSelector::Id(id_val) = s {
                self.by_id.entry(id_val.as_str()).or_default().push(entry);
                return;
            }
        }
        for s in &rightmost.simple {
            if let SimpleSelector::Class(cls_val) = s {
                self.by_class.entry(cls_val.as_str()).or_default().push(entry);
                return;
            }
        }
        if let Some(tag) = rightmost.tag {
            self.by_tag.entry(tag).or_default().push(entry);
            return;
        }
        self.universal.push(entry);
    }

    #[inline]
    fn collect_matches(
        &self,
        doc: &Document,
        id: NodeId,
        matched: &mut Vec<(Specificity, usize, usize, &'a Declaration)>,
    ) {
        let mut check_bucket = |bucket: &[IndexedSelector<'a>]| {
            for cand in bucket {
                if matches_complex(doc, id, cand.selector) {
                    let spec = cand.selector.specificity;
                    for (decl_idx, decl) in cand.declarations.iter().enumerate() {
                        matched.push((spec, cand.rule_order, decl_idx, decl));
                    }
                }
            }
        };

        if let Some(elem_id) = doc.id_attr(id) {
            if let Some(b) = self.by_id.get(elem_id) {
                check_bucket(b);
            }
        }
        if let Some(class_attr) = doc.class_attr(id) {
            for cls in class_attr.split_ascii_whitespace() {
                if let Some(b) = self.by_class.get(cls) {
                    check_bucket(b);
                }
            }
        }
        let tag = doc.node(id).tag;
        if let Some(b) = self.by_tag.get(&tag) {
            check_bucket(b);
        }
        if !self.universal.is_empty() {
            check_bucket(&self.universal);
        }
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

        let rule_index = RuleIndex::build(&sheets, viewport);
        let mut styles = HashMap::with_capacity(doc.node_count() / 3);
        let mut matched_buf = Vec::with_capacity(32);
        Self::compute_recursive(
            doc,
            doc.root(),
            None,
            &rule_index,
            viewport,
            &mut matched_buf,
            &mut styles,
            0,
        );
        styles.shrink_to_fit();
        StyleTree { styles }
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_recursive<'a>(
        doc: &Document,
        id: NodeId,
        parent_style: Option<&ComputedStyle>,
        rule_index: &RuleIndex<'a>,
        viewport: Viewport,
        matched: &mut Vec<(Specificity, usize, usize, &'a Declaration)>,
        out: &mut HashMap<NodeId, ComputedStyle>,
        depth: usize,
    ) {
        if depth > 128 {
            return;
        }
        let node = doc.node(id);
        match node.kind {
            NodeKind::Text | NodeKind::Comment | NodeKind::Doctype => return,
            NodeKind::Document => {
                for child in doc.children(id) {
                    Self::compute_recursive(
                        doc,
                        child,
                        parent_style,
                        rule_index,
                        viewport,
                        matched,
                        out,
                        depth + 1,
                    );
                }
                return;
            }
            NodeKind::Element => {}
        }

        let mut st = default_ua_style(doc, id, parent_style);

        // Collect matched author rules via O(1) rightmost selector index
        matched.clear();
        rule_index.collect_matches(doc, id, matched);
        if matched.len() > 1 {
            matched.sort_by_key(|(spec, rule_ord, decl_ord, decl)| {
                (decl.important, *spec, *rule_ord, *decl_ord)
            });
        }

        // Pass 1: apply CSS custom properties (--*) first so `var(...)` resolves accurately
        for (_, _, _, decl) in matched.iter() {
            if decl.property.starts_with("--") {
                apply_declaration(&mut st, decl, viewport);
            }
        }
        for (_, _, _, decl) in matched.iter() {
            if !decl.property.starts_with("--") {
                apply_declaration(&mut st, decl, viewport);
            }
        }

        // Inline `style="..."` attribute overrides normal author rules
        if let Some(inline) = doc.get_attr(id, sym::STYLE) {
            let mut decls = parse_inline_style(inline);
            decls.sort_by_key(|d| d.important);
            for decl in &decls {
                if decl.property.starts_with("--") {
                    apply_declaration(&mut st, decl, viewport);
                }
            }
            for decl in &decls {
                if !decl.property.starts_with("--") {
                    apply_declaration(&mut st, decl, viewport);
                }
            }
        }

        // HTML `[hidden]` attribute behaves like `display: none` unless overridden
        if node.flags.contains(NodeFlags::HIDDEN) && doc.get_attr(id, sym::STYLE).is_none() {
            st.display = Display::None;
        }

        // Short-circuit subtrees with `display: none` to skip wasted work
        if st.display != Display::None {
            for child in doc.children(id) {
                Self::compute_recursive(
                    doc,
                    child,
                    Some(&st),
                    rule_index,
                    viewport,
                    matched,
                    out,
                    depth + 1,
                );
            }
        }

        out.insert(id, st);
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
        st.custom_props = p.custom_props.clone();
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
            st.cursor = Cow::Borrowed("pointer");
        }
        sym::BUTTON => {
            st.padding = Edges { top: 6.0, right: 12.0, bottom: 6.0, left: 12.0 };
            st.border_width = Edges { top: 1.0, right: 1.0, bottom: 1.0, left: 1.0 };
            st.background_color = Color { r: 240, g: 240, b: 245, a: 255 };
            st.cursor = Cow::Borrowed("pointer");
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
    if decl.property.starts_with("--") {
        let arc_map = st
            .custom_props
            .get_or_insert_with(|| Arc::new(HashMap::with_capacity(4)));
        Arc::make_mut(arc_map).insert(decl.property.clone(), decl.value.trim().to_string());
        return;
    }

    let resolved = resolve_css_vars(decl.value.trim(), st.custom_props.as_deref(), 0);
    let v = resolved.trim().to_ascii_lowercase();
    match decl.property.as_str() {
        "display" => {
            st.display = match v.as_str() {
                "none" => Display::None,
                "block" | "flow-root" => Display::Block,
                "inline" => Display::Inline,
                "inline-block" | "inline-flex" | "inline-grid" => Display::InlineBlock,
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
        "box-sizing" => {
            st.box_sizing_border_box = v == "border-box";
        }
        "opacity" => {
            if let Ok(o) = v.parse::<f32>() {
                st.opacity = o.clamp(0.0, 1.0);
            }
        }
        "width" => st.width = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size),
        "height" => st.height = parse_length(&v, vp.height as f32, vp.height as f32, st.font_size),
        "min-width" => st.min_width = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size),
        "max-width" => st.max_width = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size),
        "min-height" => st.min_height = parse_length(&v, vp.height as f32, vp.height as f32, st.font_size),
        "max-height" => st.max_height = parse_length(&v, vp.height as f32, vp.height as f32, st.font_size),
        "top" => st.top = parse_length(&v, vp.height as f32, vp.height as f32, st.font_size),
        "bottom" => st.bottom = parse_length(&v, vp.height as f32, vp.height as f32, st.font_size),
        "left" => st.left = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size),
        "right" => st.right = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size),
        "gap" | "grid-gap" | "column-gap" | "row-gap" => {
            if let Some(g) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) {
                st.gap = g.max(0.0);
            }
        }
        "grid-template-columns" => {
            st.grid_columns = parse_grid_col_count(&v);
        }
        "font-size" => {
            if let Some(px) = parse_length(&v, 16.0, vp.height as f32, st.font_size) {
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
            if let Some(e) = parse_edges(&v, vp.width as f32, vp.height as f32, st.font_size) {
                st.margin = e;
            }
        }
        "margin-top" => if let Some(x) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) { st.margin.top = x; },
        "margin-right" => if let Some(x) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) { st.margin.right = x; },
        "margin-bottom" => if let Some(x) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) { st.margin.bottom = x; },
        "margin-left" => if let Some(x) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) { st.margin.left = x; },
        "padding" => {
            if let Some(e) = parse_edges(&v, vp.width as f32, vp.height as f32, st.font_size) {
                st.padding = e;
            }
        }
        "padding-top" => if let Some(x) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) { st.padding.top = x; },
        "padding-right" => if let Some(x) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) { st.padding.right = x; },
        "padding-bottom" => if let Some(x) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) { st.padding.bottom = x; },
        "padding-left" => if let Some(x) = parse_length(&v, vp.width as f32, vp.height as f32, st.font_size) { st.padding.left = x; },
        "border-width" => {
            if let Some(e) = parse_edges(&v, vp.width as f32, vp.height as f32, st.font_size) {
                st.border_width = e;
            }
        }
        "border" => {
            if let Some(tok) = v.split_ascii_whitespace().next() {
                if let Some(bw) = parse_length(tok, vp.width as f32, vp.height as f32, st.font_size) {
                    st.border_width = Edges { top: bw, right: bw, bottom: bw, left: bw };
                }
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
            st.cursor = match v.as_str() {
                "auto" => Cow::Borrowed("auto"),
                "pointer" => Cow::Borrowed("pointer"),
                "default" => Cow::Borrowed("default"),
                "text" => Cow::Borrowed("text"),
                "not-allowed" => Cow::Borrowed("not-allowed"),
                "none" => Cow::Borrowed("none"),
                _ => Cow::Owned(v),
            };
        }
        "overflow" => {
            st.overflow_hidden = v == "hidden" || v == "clip";
        }
        "clip"
            if v.contains("rect(0")
                && (v.contains("0, 0, 0")
                    || v.contains("0px, 0px, 0px")
                    || v.contains("0 0 0")) =>
        {
            st.visually_hidden = true;
        }
        "clip-path" if v.contains("inset(50%)") || v.contains("inset(100%)") => {
            st.visually_hidden = true;
        }
        _ => {}
    }
}

fn resolve_css_vars(raw: &str, vars: Option<&HashMap<String, String>>, depth: usize) -> String {
    if depth > 6 || !raw.contains("var(") {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(idx) = rest.find("var(") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 4..];
        let mut pdepth = 1i32;
        let mut end = after.len();
        for (i, ch) in after.char_indices() {
            match ch {
                '(' => pdepth += 1,
                ')' => {
                    pdepth -= 1;
                    if pdepth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let inner = &after[..end];
        let (var_name, fallback) = match inner.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inner.trim(), None),
        };
        if let Some(val) = vars.and_then(|m| m.get(var_name)) {
            out.push_str(&resolve_css_vars(val, vars, depth + 1));
        } else if let Some(fb) = fallback {
            out.push_str(&resolve_css_vars(fb, vars, depth + 1));
        }
        rest = if end < after.len() { &after[end + 1..] } else { "" };
    }
    out.push_str(rest);
    out
}

fn parse_grid_col_count(v: &str) -> u16 {
    if let Some(rest) = v.strip_prefix("repeat(") {
        if let Some((cnt, _)) = rest.split_once(',') {
            if let Ok(n) = cnt.trim().parse::<u16>() {
                return n.clamp(1, 24);
            }
        }
    }
    let tracks = v.split_ascii_whitespace().count();
    (tracks as u16).clamp(1, 24)
}

fn parse_length(v: &str, basis_w: f32, basis_h: f32, font_size: f32) -> Option<f32> {
    let v = v.trim();
    if v == "0" {
        return Some(0.0);
    }
    if v == "auto" || v == "none" {
        return None;
    }
    // Evaluate simple `calc(A + B)` or `calc(A - B)`
    if let Some(inner) = v.strip_prefix("calc(").and_then(|s| s.strip_suffix(')')) {
        if let Some((lhs, rhs)) = inner.split_once(" - ") {
            let a = parse_length(lhs, basis_w, basis_h, font_size)?;
            let b = parse_length(rhs, basis_w, basis_h, font_size)?;
            return Some(a - b);
        }
        if let Some((lhs, rhs)) = inner.split_once(" + ") {
            let a = parse_length(lhs, basis_w, basis_h, font_size)?;
            let b = parse_length(rhs, basis_w, basis_h, font_size)?;
            return Some(a + b);
        }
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
        return pct.trim().parse::<f32>().ok().map(|n| basis_w * (n / 100.0));
    }
    if let Some(vw) = v.strip_suffix("vw") {
        return vw.trim().parse::<f32>().ok().map(|n| basis_w * (n / 100.0));
    }
    if let Some(vh) = v.strip_suffix("vh") {
        return vh.trim().parse::<f32>().ok().map(|n| basis_h * (n / 100.0));
    }
    v.parse().ok()
}

fn parse_edges(v: &str, basis_w: f32, basis_h: f32, font_size: f32) -> Option<Edges> {
    let vals: Vec<f32> = v
        .split_ascii_whitespace()
        .filter_map(|t| parse_length(t, basis_w, basis_h, font_size))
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
    if let Some(inner) = trimmed
        .strip_prefix("hsla(")
        .or_else(|| trimmed.strip_prefix("hsl("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let nums: Vec<f32> = inner
            .split([',', '/', ' '])
            .filter(|t| !t.is_empty())
            .filter_map(|t| t.trim().trim_end_matches('%').trim_end_matches("deg").parse::<f32>().ok())
            .collect();
        if nums.len() >= 3 {
            let (r, g, b) = hsl_to_rgb(nums[0], nums[1] / 100.0, nums[2] / 100.0);
            let a = if nums.len() >= 4 { (nums[3].clamp(0.0, 1.0) * 255.0).round() as u8 } else { 255 };
            return Some(Color { r, g, b, a });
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
            4 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
                Some(Color { r, g, b, a })
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Color { r, g, b, a: 255 })
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Color { r, g, b, a })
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
        "yellow" => Some(Color { r: 234, g: 179, b: 8, a: 255 }),
        "orange" => Some(Color { r: 249, g: 115, b: 22, a: 255 }),
        "purple" => Some(Color { r: 147, g: 51, b: 234, a: 255 }),
        "cyan" | "aqua" => Some(Color { r: 6, g: 182, b: 212, a: 255 }),
        "navy" => Some(Color { r: 0, g: 0, b: 128, a: 255 }),
        "teal" => Some(Color { r: 0, g: 128, b: 128, a: 255 }),
        "silver" => Some(Color { r: 192, g: 192, b: 192, a: 255 }),
        "gray" | "grey" => Some(Color { r: 107, g: 114, b: 128, a: 255 }),
        "transparent" => Some(Color::TRANSPARENT),
        _ => None,
    }
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r1 + m) * 255.0).round() as u8,
        ((g1 + m) * 255.0).round() as u8,
        ((b1 + m) * 255.0).round() as u8,
    )
}
