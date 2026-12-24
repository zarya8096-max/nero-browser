use crate::css::{parse_inline_style, Declaration, StyleRule, Stylesheet};
use crate::selector::{
    matches_complex, ComplexSelector, PseudoElement, SimpleSelector, Specificity,
};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum FlexDirection {
    #[default]
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum FlexWrap {
    #[default]
    Nowrap,
    Wrap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum JustifyContent {
    #[default]
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AlignItems {
    #[default]
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    Baseline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum WhiteSpace {
    #[default]
    Normal,
    Nowrap,
    Pre,
    PreWrap,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum GridTrack {
    Px(f32),
    Pct(f32),
    Fr(f32),
    Auto,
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
    pub margin_auto_left: bool,
    pub margin_auto_right: bool,
    pub padding: Edges,
    pub border_width: Edges,
    pub border_color: Color,
    pub border_radius: f32,
    pub box_shadow: bool,
    pub gap: f32,
    pub row_gap: f32,
    pub column_gap: f32,
    pub grid_columns: u16,
    pub grid_template_columns: Vec<GridTrack>,
    pub grid_column_span: u16,
    pub grid_column_start: Option<u16>,
    pub grid_row_span: u16,
    pub grid_template_areas: Vec<Vec<String>>,
    pub grid_area: Option<String>,
    pub aspect_ratio: Option<f32>,
    pub content: Option<String>,
    pub overflow: Cow<'static, str>,
    pub font_size: f32,
    pub font_weight: u16,
    pub font_family: Cow<'static, str>,
    pub line_height: f32,
    pub color: Color,
    pub background_color: Color,
    pub text_align: TextAlign,
    pub white_space: WhiteSpace,
    pub text_decoration_underline: bool,
    pub z_index: i32,
    pub flex_row: bool,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_self: Option<AlignItems>,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Option<f32>,
    pub order: i32,
    pub top: Option<f32>,
    pub left: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub translate_x: f32,
    pub translate_y: f32,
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
            margin_auto_left: false,
            margin_auto_right: false,
            padding: Edges::default(),
            border_width: Edges::default(),
            border_color: Color { r: 203, g: 213, b: 225, a: 255 },
            border_radius: 0.0,
            box_shadow: false,
            gap: 0.0,
            row_gap: 0.0,
            column_gap: 0.0,
            grid_columns: 1,
            grid_template_columns: Vec::new(),
            grid_column_span: 1,
            grid_column_start: None,
            grid_row_span: 1,
            grid_template_areas: Vec::new(),
            grid_area: None,
            aspect_ratio: None,
            content: None,
            overflow: Cow::Borrowed("visible"),
            font_size: 16.0,
            font_weight: 400,
            font_family: Cow::Borrowed("sans-serif"),
            line_height: 22.0,
            color: Color::BLACK,
            background_color: Color::TRANSPARENT,
            text_align: TextAlign::Left,
            white_space: WhiteSpace::Normal,
            text_decoration_underline: false,
            z_index: 0,
            flex_row: true,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Nowrap,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            align_self: None,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: None,
            order: 0,
            top: None,
            left: None,
            right: None,
            bottom: None,
            translate_x: 0.0,
            translate_y: 0.0,
            pointer_events_none: false,
            cursor: Cow::Borrowed("auto"),
            overflow_hidden: false,
            visually_hidden: false,
            custom_props: None,
        }
    }
}

impl ComputedStyle {
    /// Emits CDP `CSS.getComputedStyleForNode` property list (including custom `--*` properties).
    pub fn to_cdp_properties(&self) -> Vec<(String, String)> {
        let mut out = vec![
            ("display".into(), enum_kebab(format!("{:?}", self.display))),
            ("visibility".into(), enum_kebab(format!("{:?}", self.visibility))),
            ("position".into(), enum_kebab(format!("{:?}", self.position))),
            ("opacity".into(), format!("{}", self.opacity)),
            (
                "box-sizing".into(),
                if self.box_sizing_border_box { "border-box" } else { "content-box" }.into(),
            ),
            ("font-size".into(), format!("{}px", self.font_size)),
            ("font-weight".into(), format!("{}", self.font_weight)),
            ("font-family".into(), self.font_family.to_string()),
            ("line-height".into(), format!("{}px", self.line_height)),
            ("color".into(), self.color.to_css_string()),
            ("background-color".into(), self.background_color.to_css_string()),
            ("border-color".into(), self.border_color.to_css_string()),
            ("border-radius".into(), format!("{}px", self.border_radius)),
            ("border-top-width".into(), format!("{}px", self.border_width.top)),
            ("border-right-width".into(), format!("{}px", self.border_width.right)),
            ("border-bottom-width".into(), format!("{}px", self.border_width.bottom)),
            ("border-left-width".into(), format!("{}px", self.border_width.left)),
            ("margin-top".into(), format!("{}px", self.margin.top)),
            ("margin-right".into(), format!("{}px", self.margin.right)),
            ("margin-bottom".into(), format!("{}px", self.margin.bottom)),
            ("margin-left".into(), format!("{}px", self.margin.left)),
            ("padding-top".into(), format!("{}px", self.padding.top)),
            ("padding-right".into(), format!("{}px", self.padding.right)),
            ("padding-bottom".into(), format!("{}px", self.padding.bottom)),
            ("padding-left".into(), format!("{}px", self.padding.left)),
            ("gap".into(), format!("{}px", self.gap)),
            ("row-gap".into(), format!("{}px", self.row_gap)),
            ("column-gap".into(), format!("{}px", self.column_gap)),
            ("flex-direction".into(), enum_kebab(format!("{:?}", self.flex_direction))),
            ("flex-wrap".into(), enum_kebab(format!("{:?}", self.flex_wrap))),
            ("justify-content".into(), enum_kebab(format!("{:?}", self.justify_content))),
            ("align-items".into(), enum_kebab(format!("{:?}", self.align_items))),
            ("flex-grow".into(), format!("{}", self.flex_grow)),
            ("flex-shrink".into(), format!("{}", self.flex_shrink)),
            ("order".into(), format!("{}", self.order)),
            ("text-align".into(), enum_kebab(format!("{:?}", self.text_align))),
            ("white-space".into(), enum_kebab(format!("{:?}", self.white_space))),
            (
                "text-decoration".into(),
                if self.text_decoration_underline { "underline" } else { "none" }.into(),
            ),
            ("overflow".into(), self.overflow.to_string()),
            ("z-index".into(), format!("{}", self.z_index)),
            ("cursor".into(), self.cursor.to_string()),
        ];
        if let Some(ar) = self.aspect_ratio {
            out.push(("aspect-ratio".into(), format!("{ar}")));
        }
        if let Some(ref c) = self.content {
            out.push(("content".into(), format!("\"{c}\"")));
        }
        if let Some(w) = self.width {
            out.push(("width".into(), format!("{w}px")));
        }
        if let Some(h) = self.height {
            out.push(("height".into(), format!("{h}px")));
        }
        if let Some(vars) = &self.custom_props {
            for (k, v) in vars.iter() {
                out.push((k.clone(), v.clone()));
            }
        }
        out
    }
}

fn enum_kebab(dbg: String) -> String {
    let mut out = String::with_capacity(dbg.len() + 2);
    for (i, ch) in dbg.chars().enumerate() {
        if ch.is_ascii_uppercase() && i > 0 {
            out.push('-');
        }
        out.push(ch.to_ascii_lowercase());
    }
    out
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
    pseudo_before: HashMap<NodeId, ComputedStyle>,
    pseudo_after: HashMap<NodeId, ComputedStyle>,
}

impl StyleTree {
    pub fn get(&self, id: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(&id)
    }

    pub fn before(&self, id: NodeId) -> Option<&ComputedStyle> {
        self.pseudo_before.get(&id)
    }

    pub fn after(&self, id: NodeId) -> Option<&ComputedStyle> {
        self.pseudo_after.get(&id)
    }

    pub fn memory_bytes(&self) -> usize {
        (self.styles.capacity() + self.pseudo_before.capacity() + self.pseudo_after.capacity())
            * (std::mem::size_of::<NodeId>() + std::mem::size_of::<ComputedStyle>() + 16)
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
    before_entries: Vec<IndexedSelector<'a>>,
    after_entries: Vec<IndexedSelector<'a>>,
}

impl<'a> RuleIndex<'a> {
    fn build(sheets: &'a [Arc<Stylesheet>], viewport: Viewport) -> Self {
        let mut idx = Self {
            by_id: HashMap::new(),
            by_class: HashMap::new(),
            by_tag: HashMap::new(),
            universal: Vec::new(),
            before_entries: Vec::new(),
            after_entries: Vec::new(),
        };
        let mut rule_order = 0usize;
        for sheet in sheets {
            for rule in &sheet.rules {
                if !rule.media.iter().all(|mc| mc.matches(viewport)) {
                    continue;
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
        if let Some((rightmost, _)) = sel.parts.first() {
            match rightmost.pseudo_element {
                Some(PseudoElement::Before) => {
                    self.before_entries.push(entry);
                    return;
                }
                Some(PseudoElement::After) => {
                    self.after_entries.push(entry);
                    return;
                }
                None => {}
            }
        }
        let Some((rightmost, _)) = sel.parts.first() else {
            self.universal.push(entry);
            return;
        };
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

/// Matched CSS rule returned for CDP `CSS.getMatchedStylesForNode`: `(selector, [(name, value, important)])`.
pub type MatchedRule = (String, Vec<(String, String, bool)>);

pub struct StyleEngine;

impl StyleEngine {
    pub fn compute(
        doc: &Document,
        external_sheets: &[Arc<Stylesheet>],
        viewport: Viewport,
    ) -> StyleTree {
        let mut sheets: Vec<Arc<Stylesheet>> = Vec::with_capacity(external_sheets.len() + 4);
        sheets.extend(external_sheets.iter().cloned());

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
        let mut pseudo_before = HashMap::new();
        let mut pseudo_after = HashMap::new();
        let mut matched_buf = Vec::with_capacity(32);
        Self::compute_recursive(
            doc,
            doc.root(),
            None,
            &rule_index,
            viewport,
            &mut matched_buf,
            &mut styles,
            &mut pseudo_before,
            &mut pseudo_after,
            0,
        );
        styles.shrink_to_fit();
        pseudo_before.shrink_to_fit();
        pseudo_after.shrink_to_fit();
        StyleTree {
            styles,
            pseudo_before,
            pseudo_after,
        }
    }

    /// Returns matched author CSS rules for CDP `CSS.getMatchedStylesForNode`.
    pub fn matched_rules_for_node(
        doc: &Document,
        external_sheets: &[Arc<Stylesheet>],
        viewport: Viewport,
        target: NodeId,
    ) -> Vec<MatchedRule> {
        let mut sheets: Vec<Arc<Stylesheet>> = Vec::with_capacity(external_sheets.len() + 4);
        sheets.extend(external_sheets.iter().cloned());
        for id in doc.descendants(doc.root()) {
            let n = doc.node(id);
            if n.kind == NodeKind::Element && n.tag == sym::STYLE {
                let css = doc.text_content(id);
                if !css.trim().is_empty() {
                    sheets.push(SharedStylesheetCache::global().get_or_parse(&css));
                }
            }
        }
        let mut out = Vec::new();
        for sheet in &sheets {
            for rule in &sheet.rules {
                if !rule.media.iter().all(|mc| mc.matches(viewport)) {
                    continue;
                }
                if rule.selectors.selectors.iter().any(|s| matches_complex(doc, target, s)) {
                    let decls = rule
                        .declarations
                        .iter()
                        .map(|d| (d.property.clone(), d.value.clone(), d.important))
                        .collect();
                    out.push((rule.selector_text.clone(), decls));
                }
            }
        }
        out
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
        pseudo_before: &mut HashMap<NodeId, ComputedStyle>,
        pseudo_after: &mut HashMap<NodeId, ComputedStyle>,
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
                        pseudo_before,
                        pseudo_after,
                        depth + 1,
                    );
                }
                return;
            }
            NodeKind::Element => {}
        }

        let mut st = default_ua_style(doc, id, parent_style);

        matched.clear();
        rule_index.collect_matches(doc, id, matched);
        if matched.len() > 1 {
            matched.sort_by_key(|(spec, rule_ord, decl_ord, decl)| {
                (decl.important, *spec, *rule_ord, *decl_ord)
            });
        }

        // Pass 1: custom properties (--*) before normal properties so var() resolves accurately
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

        if node.flags.contains(NodeFlags::HIDDEN) && doc.get_attr(id, sym::STYLE).is_none() {
            st.display = Display::None;
        }

        if st.display != Display::None {
            if !rule_index.before_entries.is_empty() {
                if let Some(pst) = compute_pseudo_style(doc, id, &st, &rule_index.before_entries, viewport) {
                    pseudo_before.insert(id, pst);
                }
            }
            if !rule_index.after_entries.is_empty() {
                if let Some(pst) = compute_pseudo_style(doc, id, &st, &rule_index.after_entries, viewport) {
                    pseudo_after.insert(id, pst);
                }
            }
            for child in doc.children(id) {
                Self::compute_recursive(
                    doc,
                    child,
                    Some(&st),
                    rule_index,
                    viewport,
                    matched,
                    out,
                    pseudo_before,
                    pseudo_after,
                    depth + 1,
                );
            }
        }

        out.insert(id, st);
    }
}

fn compute_pseudo_style(
    doc: &Document,
    id: NodeId,
    parent: &ComputedStyle,
    entries: &[IndexedSelector<'_>],
    viewport: Viewport,
) -> Option<ComputedStyle> {
    let mut hits: Vec<(Specificity, usize, usize, &Declaration)> = Vec::new();
    for cand in entries {
        if matches_complex(doc, id, cand.selector) {
            let spec = cand.selector.specificity;
            for (d_idx, decl) in cand.declarations.iter().enumerate() {
                hits.push((spec, cand.rule_order, d_idx, decl));
            }
        }
    }
    if hits.is_empty() {
        return None;
    }
    hits.sort_by_key(|(spec, r_ord, d_ord, d)| (d.important, *spec, *r_ord, *d_ord));
    let mut st = ComputedStyle {
        color: parent.color,
        font_size: parent.font_size,
        font_weight: parent.font_weight,
        font_family: parent.font_family.clone(),
        line_height: parent.line_height,
        custom_props: parent.custom_props.clone(),
        ..ComputedStyle::default()
    };
    for (_, _, _, decl) in &hits {
        apply_declaration_with_doc(&mut st, decl, viewport, Some((doc, id)));
    }
    let content = st.content.as_deref()?;
    if content.is_empty() || content == "none" || content == "normal" {
        return None;
    }
    Some(st)
}

fn default_ua_style(doc: &Document, id: NodeId, parent: Option<&ComputedStyle>) -> ComputedStyle {
    let tag = doc.node(id).tag;
    let mut st = ComputedStyle::default();

    if let Some(p) = parent {
        st.color = p.color;
        st.font_size = p.font_size;
        st.font_weight = p.font_weight;
        st.font_family = p.font_family.clone();
        st.line_height = p.line_height;
        st.text_align = p.text_align;
        st.white_space = p.white_space;
        st.visibility = p.visibility;
        st.cursor = p.cursor.clone();
        st.custom_props = p.custom_props.clone();
    }
    if let Some(dir) = doc.get_attr_str(id, "dir") {
        if dir.eq_ignore_ascii_case("rtl") {
            st.text_align = TextAlign::Right;
        } else if dir.eq_ignore_ascii_case("ltr") {
            st.text_align = TextAlign::Left;
        }
    }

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

    if tag == sym::INPUT
        && doc
            .get_attr(id, sym::TYPE)
            .map(|t| t.eq_ignore_ascii_case("hidden"))
            .unwrap_or(false)
    {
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
        sym::PRE | sym::CODE => {
            st.font_family = Cow::Borrowed("monospace");
            if tag == sym::PRE {
                st.white_space = WhiteSpace::Pre;
                st.margin = Edges { top: 8.0, right: 0.0, bottom: 8.0, left: 0.0 };
            }
        }
        sym::UL | sym::OL => {
            st.padding = Edges { top: 0.0, right: 0.0, bottom: 0.0, left: 24.0 };
            st.margin = Edges { top: 8.0, right: 0.0, bottom: 8.0, left: 0.0 };
        }
        sym::A => {
            st.color = Color::LINK_BLUE;
            st.text_decoration_underline = true;
            st.cursor = Cow::Borrowed("pointer");
        }
        sym::BUTTON => {
            st.padding = Edges { top: 6.0, right: 12.0, bottom: 6.0, left: 12.0 };
            st.border_width = Edges { top: 1.0, right: 1.0, bottom: 1.0, left: 1.0 };
            st.border_color = Color { r: 148, g: 163, b: 184, a: 255 };
            st.border_radius = 4.0;
            st.background_color = Color { r: 240, g: 240, b: 245, a: 255 };
            st.cursor = Cow::Borrowed("pointer");
        }
        sym::INPUT | sym::TEXTAREA | sym::SELECT => {
            st.padding = Edges { top: 6.0, right: 8.0, bottom: 6.0, left: 8.0 };
            st.border_width = Edges { top: 1.0, right: 1.0, bottom: 1.0, left: 1.0 };
            st.border_color = Color { r: 148, g: 163, b: 184, a: 255 };
            st.border_radius = 3.0;
            st.background_color = Color::WHITE;
        }
        sym::TABLE => {
            st.margin = Edges { top: 6.0, right: 0.0, bottom: 6.0, left: 0.0 };
        }
        sym::TD | sym::TH => {
            st.padding = Edges { top: 4.0, right: 8.0, bottom: 4.0, left: 8.0 };
            if tag == sym::TH {
                st.font_weight = 700;
            }
        }
        sym::HR => {
            st.border_width = Edges { top: 1.0, right: 0.0, bottom: 0.0, left: 0.0 };
            st.margin = Edges { top: 8.0, right: 0.0, bottom: 8.0, left: 0.0 };
        }
        sym::STRONG | sym::B => {
            st.font_weight = 700;
        }
        _ => {}
    }

    st
}

fn apply_declaration(st: &mut ComputedStyle, decl: &Declaration, vp: Viewport) {
    apply_declaration_with_doc(st, decl, vp, None);
}

fn apply_declaration_with_doc(
    st: &mut ComputedStyle,
    decl: &Declaration,
    vp: Viewport,
    owner: Option<(&Document, NodeId)>,
) {
    if decl.property.starts_with("--") {
        let arc_map = st
            .custom_props
            .get_or_insert_with(|| Arc::new(HashMap::with_capacity(4)));
        Arc::make_mut(arc_map).insert(decl.property.clone(), decl.value.trim().to_string());
        return;
    }

    let resolved = resolve_css_vars(decl.value.trim(), st.custom_props.as_deref(), 0);
    let v = resolved.trim().to_ascii_lowercase();
    let vw = vp.width as f32;
    let vh = vp.height as f32;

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
        "box-sizing" => st.box_sizing_border_box = v == "border-box",
        "opacity" => {
            if let Ok(o) = v.parse::<f32>() {
                st.opacity = o.clamp(0.0, 1.0);
            }
        }
        "width" => st.width = parse_length(&v, vw, vh, st.font_size, vw, vh),
        "height" => st.height = parse_length(&v, vh, vh, st.font_size, vw, vh),
        "min-width" => st.min_width = parse_length(&v, vw, vh, st.font_size, vw, vh),
        "max-width" => st.max_width = parse_length(&v, vw, vh, st.font_size, vw, vh),
        "min-height" => st.min_height = parse_length(&v, vh, vh, st.font_size, vw, vh),
        "max-height" => st.max_height = parse_length(&v, vh, vh, st.font_size, vw, vh),
        "top" => st.top = parse_length(&v, vh, vh, st.font_size, vw, vh),
        "bottom" => st.bottom = parse_length(&v, vh, vh, st.font_size, vw, vh),
        "left" => st.left = parse_length(&v, vw, vh, st.font_size, vw, vh),
        "right" => st.right = parse_length(&v, vw, vh, st.font_size, vw, vh),
        "inset" => {
            let toks: Vec<&str> = split_top_level_ws(&v);
            let parsed: Vec<Option<f32>> = toks
                .iter()
                .map(|t| parse_length(t, vw, vh, st.font_size, vw, vh))
                .collect();
            match parsed.as_slice() {
                [a] => {
                    st.top = *a;
                    st.right = *a;
                    st.bottom = *a;
                    st.left = *a;
                }
                [tb, lr] => {
                    st.top = *tb;
                    st.bottom = *tb;
                    st.right = *lr;
                    st.left = *lr;
                }
                [t, lr, b] => {
                    st.top = *t;
                    st.right = *lr;
                    st.left = *lr;
                    st.bottom = *b;
                }
                [t, r, b, l, ..] => {
                    st.top = *t;
                    st.right = *r;
                    st.bottom = *b;
                    st.left = *l;
                }
                _ => {}
            }
        }
        "gap" | "grid-gap" => {
            let toks = split_top_level_ws(&v);
            if let Some(rg) = toks.first().and_then(|t| parse_length(t, vw, vh, st.font_size, vw, vh)) {
                st.row_gap = rg.max(0.0);
                let cg = toks
                    .get(1)
                    .and_then(|t| parse_length(t, vw, vh, st.font_size, vw, vh))
                    .unwrap_or(rg);
                st.column_gap = cg.max(0.0);
                st.gap = st.column_gap;
            }
        }
        "column-gap" | "grid-column-gap" => {
            if let Some(g) = parse_length(&v, vw, vh, st.font_size, vw, vh) {
                st.column_gap = g.max(0.0);
                st.gap = st.column_gap;
            }
        }
        "row-gap" | "grid-row-gap" => {
            if let Some(g) = parse_length(&v, vh, vh, st.font_size, vw, vh) {
                st.row_gap = g.max(0.0);
            }
        }
        "grid-template-columns" => {
            let tracks = parse_grid_tracks(&v, vw, vh, st.font_size);
            if !tracks.is_empty() {
                st.grid_columns = (tracks.len() as u16).clamp(1, 24);
                st.grid_template_columns = tracks;
            }
        }
        "grid-column" => {
            if let Some(idx) = v.find("span") {
                if let Some(n) = v[idx + 4..]
                    .trim()
                    .split_ascii_whitespace()
                    .next()
                    .and_then(|t| t.parse::<u16>().ok())
                {
                    st.grid_column_span = n.clamp(1, 24);
                }
            } else if let Some((s, e)) = v.split_once('/') {
                let start = s.trim().parse::<u16>().ok();
                st.grid_column_start = start;
                if let Some(end_tok) = e.trim().strip_prefix("span") {
                    if let Ok(n) = end_tok.trim().parse::<u16>() {
                        st.grid_column_span = n.clamp(1, 24);
                    }
                } else if let (Some(sv), Ok(ev)) = (start, e.trim().parse::<u16>()) {
                    if ev > sv {
                        st.grid_column_span = (ev - sv).clamp(1, 24);
                    }
                }
            } else if let Ok(sv) = v.parse::<u16>() {
                st.grid_column_start = Some(sv);
            }
        }
        "grid-row" => {
            if let Some(idx) = v.find("span") {
                if let Some(n) = v[idx + 4..]
                    .trim()
                    .split_ascii_whitespace()
                    .next()
                    .and_then(|t| t.parse::<u16>().ok())
                {
                    st.grid_row_span = n.clamp(1, 24);
                }
            }
        }
        "grid-template-areas" => {
            let mut rows = Vec::new();
            let mut cur = resolved.trim();
            while let Some(q1) = cur.find(['"', '\'']) {
                let qch = cur.as_bytes()[q1] as char;
                let rest = &cur[q1 + 1..];
                if let Some(q2) = rest.find(qch) {
                    let row: Vec<String> = rest[..q2]
                        .split_ascii_whitespace()
                        .map(|t| t.to_ascii_lowercase())
                        .collect();
                    if !row.is_empty() {
                        rows.push(row);
                    }
                    cur = &rest[q2 + 1..];
                } else {
                    break;
                }
            }
            if !rows.is_empty() {
                st.grid_template_areas = rows;
            }
        }
        "grid-area" => {
            if !v.contains('/') && !v.contains(' ') && v != "auto" {
                st.grid_area = Some(v.clone());
            }
        }
        "aspect-ratio" => {
            if v == "auto" {
                st.aspect_ratio = None;
            } else if let Some((a, b)) = v.split_once('/') {
                if let (Ok(num), Ok(den)) = (a.trim().parse::<f32>(), b.trim().parse::<f32>()) {
                    if num > 0.0 && den > 0.0 {
                        st.aspect_ratio = Some(num / den);
                    }
                }
            } else if let Ok(r) = v.parse::<f32>() {
                if r > 0.0 {
                    st.aspect_ratio = Some(r);
                }
            }
        }
        "content" => {
            let raw = resolved.trim();
            if raw.eq_ignore_ascii_case("none") || raw.eq_ignore_ascii_case("normal") {
                st.content = None;
            } else if (raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2)
                || (raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2)
            {
                st.content = Some(raw[1..raw.len() - 1].to_string());
            } else if let Some(inner) = raw
                .strip_prefix("attr(")
                .and_then(|s| s.strip_suffix(')'))
            {
                let attr_name = inner.trim();
                if let Some((doc, id)) = owner {
                    st.content = doc.get_attr_str(id, attr_name).map(|x| x.to_string());
                }
            }
        }
        "font-size" => {
            if let Some(px) = parse_length(&v, st.font_size, vh, st.font_size, vw, vh) {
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
        "font-family" => {
            if v.contains("mono") || v.contains("courier") || v.contains("consolas") {
                st.font_family = Cow::Borrowed("monospace");
            } else if v.contains("serif") && !v.contains("sans-serif") {
                st.font_family = Cow::Borrowed("serif");
            } else {
                st.font_family = Cow::Owned(resolved.trim().to_string());
            }
        }
        "line-height" => {
            if v == "normal" {
                st.line_height = st.font_size * 1.35;
            } else if let Ok(mult) = v.parse::<f32>() {
                st.line_height = (mult * st.font_size).max(8.0);
            } else if let Some(px) = parse_length(&v, st.font_size, vh, st.font_size, vw, vh) {
                st.line_height = px.max(8.0);
            }
        }
        "margin" => {
            let toks = split_top_level_ws(&v);
            let is_auto = |t: &str| t == "auto";
            if let Some(e) = parse_edges_opt(&toks, vw, vh, st.font_size) {
                st.margin = e;
            }
            match toks.as_slice() {
                [a] => {
                    st.margin_auto_left = is_auto(a);
                    st.margin_auto_right = is_auto(a);
                }
                [_tb, lr] => {
                    st.margin_auto_left = is_auto(lr);
                    st.margin_auto_right = is_auto(lr);
                }
                [_t, lr, _b] => {
                    st.margin_auto_left = is_auto(lr);
                    st.margin_auto_right = is_auto(lr);
                }
                [_t, r, _b, l, ..] => {
                    st.margin_auto_right = is_auto(r);
                    st.margin_auto_left = is_auto(l);
                }
                _ => {}
            }
        }
        "margin-top" => {
            if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) {
                st.margin.top = x;
            }
        }
        "margin-right" => {
            st.margin_auto_right = v == "auto";
            if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) {
                st.margin.right = x;
            }
        }
        "margin-bottom" => {
            if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) {
                st.margin.bottom = x;
            }
        }
        "margin-left" => {
            st.margin_auto_left = v == "auto";
            if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) {
                st.margin.left = x;
            }
        }
        "padding" => {
            if let Some(e) = parse_edges(&v, vw, vh, st.font_size) {
                st.padding = e;
            }
        }
        "padding-top" => if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) { st.padding.top = x.max(0.0); },
        "padding-right" => if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) { st.padding.right = x.max(0.0); },
        "padding-bottom" => if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) { st.padding.bottom = x.max(0.0); },
        "padding-left" => if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) { st.padding.left = x.max(0.0); },
        "border-width" => {
            if let Some(e) = parse_edges(&v, vw, vh, st.font_size) {
                st.border_width = e;
            }
        }
        "border-top-width" => if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) { st.border_width.top = x.max(0.0); },
        "border-right-width" => if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) { st.border_width.right = x.max(0.0); },
        "border-bottom-width" => if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) { st.border_width.bottom = x.max(0.0); },
        "border-left-width" => if let Some(x) = parse_length(&v, vw, vh, st.font_size, vw, vh) { st.border_width.left = x.max(0.0); },
        "border-color" => {
            if let Some(c) = parse_color_with_current(&v, st.color) {
                st.border_color = c;
            }
        }
        "border-radius" => {
            if let Some(tok) = split_top_level_ws(&v).first() {
                if let Some(r) = parse_length(tok, vw, vh, st.font_size, vw, vh) {
                    st.border_radius = r.max(0.0);
                }
            }
        }
        "border" => {
            if v == "none" || v == "0" {
                st.border_width = Edges::default();
            } else {
                for tok in split_top_level_ws(&v) {
                    if let Some(bw) = parse_length(tok, vw, vh, st.font_size, vw, vh) {
                        st.border_width = Edges { top: bw, right: bw, bottom: bw, left: bw };
                    } else if let Some(c) = parse_color_with_current(tok, st.color) {
                        st.border_color = c;
                    }
                }
            }
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let bw = if v == "none" || v == "0" {
                Some(0.0)
            } else {
                split_top_level_ws(&v)
                    .iter()
                    .find_map(|tok| parse_length(tok, vw, vh, st.font_size, vw, vh))
            };
            if let Some(w) = bw {
                match decl.property.as_str() {
                    "border-top" => st.border_width.top = w,
                    "border-right" => st.border_width.right = w,
                    "border-bottom" => st.border_width.bottom = w,
                    "border-left" => st.border_width.left = w,
                    _ => {}
                }
            }
            for tok in split_top_level_ws(&v) {
                if let Some(c) = parse_color_with_current(tok, st.color) {
                    st.border_color = c;
                }
            }
        }
        "box-shadow" => {
            st.box_shadow = v != "none" && !v.is_empty();
        }
        "color" => {
            if let Some(c) = parse_color_with_current(&v, st.color) {
                st.color = c;
            }
        }
        "background" | "background-color" => {
            if let Some(c) = parse_color_with_current(&v, st.color) {
                st.background_color = c;
            } else if decl.property == "background" {
                // Extract first valid color token in shorthand like `url(...) no-repeat #fff`
                for tok in split_top_level_ws(&v) {
                    if let Some(c) = parse_color_with_current(tok, st.color) {
                        st.background_color = c;
                        break;
                    }
                }
            }
        }
        "text-align" => {
            st.text_align = match v.as_str() {
                "center" => TextAlign::Center,
                "right" | "end" => TextAlign::Right,
                "justify" => TextAlign::Justify,
                _ => TextAlign::Left,
            };
        }
        "white-space" => {
            st.white_space = match v.as_str() {
                "nowrap" => WhiteSpace::Nowrap,
                "pre" => WhiteSpace::Pre,
                "pre-wrap" | "pre-line" => WhiteSpace::PreWrap,
                _ => WhiteSpace::Normal,
            };
        }
        "text-decoration" | "text-decoration-line" => {
            st.text_decoration_underline = v.contains("underline");
        }
        "z-index" => {
            if let Ok(z) = v.parse::<i32>() {
                st.z_index = z;
            }
        }
        "flex-direction" => {
            st.flex_direction = match v.as_str() {
                "row-reverse" => FlexDirection::RowReverse,
                "column" => FlexDirection::Column,
                "column-reverse" => FlexDirection::ColumnReverse,
                _ => FlexDirection::Row,
            };
            st.flex_row = matches!(st.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
        }
        "flex-wrap" => {
            st.flex_wrap = if v.starts_with("wrap") {
                FlexWrap::Wrap
            } else {
                FlexWrap::Nowrap
            };
        }
        "justify-content" => {
            st.justify_content = match v.as_str() {
                "flex-end" | "end" | "right" => JustifyContent::FlexEnd,
                "center" => JustifyContent::Center,
                "space-between" => JustifyContent::SpaceBetween,
                "space-around" => JustifyContent::SpaceAround,
                "space-evenly" => JustifyContent::SpaceEvenly,
                _ => JustifyContent::FlexStart,
            };
        }
        "align-items" => {
            st.align_items = parse_align(&v).unwrap_or(AlignItems::Stretch);
        }
        "align-self" => {
            st.align_self = if v == "auto" { None } else { parse_align(&v) };
        }
        "flex-grow" => {
            if let Ok(g) = v.parse::<f32>() {
                st.flex_grow = g.max(0.0);
            }
        }
        "flex-shrink" => {
            if let Ok(s) = v.parse::<f32>() {
                st.flex_shrink = s.max(0.0);
            }
        }
        "flex-basis" => {
            st.flex_basis = parse_length(&v, vw, vh, st.font_size, vw, vh);
        }
        "flex" => {
            if v == "none" {
                st.flex_grow = 0.0;
                st.flex_shrink = 0.0;
                st.flex_basis = None;
            } else if v == "auto" {
                st.flex_grow = 1.0;
                st.flex_shrink = 1.0;
                st.flex_basis = None;
            } else {
                let toks = split_top_level_ws(&v);
                if let Some(t0) = toks.first() {
                    if let Ok(g) = t0.parse::<f32>() {
                        st.flex_grow = g.max(0.0);
                        st.flex_shrink = toks
                            .get(1)
                            .and_then(|s| s.parse::<f32>().ok())
                            .map(|s| s.max(0.0))
                            .unwrap_or(1.0);
                        st.flex_basis = toks
                            .get(2)
                            .and_then(|b| parse_length(b, vw, vh, st.font_size, vw, vh))
                            .or(Some(0.0));
                    } else if let Some(b) = parse_length(t0, vw, vh, st.font_size, vw, vh) {
                        st.flex_grow = 1.0;
                        st.flex_shrink = 1.0;
                        st.flex_basis = Some(b);
                    }
                }
            }
        }
        "order" => {
            if let Ok(o) = v.parse::<i32>() {
                st.order = o;
            }
        }
        "transform" => {
            if v == "none" {
                st.translate_x = 0.0;
                st.translate_y = 0.0;
            } else {
                if let Some(inner) = func_arg(&v, "translate(") {
                    let parts: Vec<&str> = inner.split(',').collect();
                    if let Some(tx) = parts.first().and_then(|s| parse_length(s.trim(), vw, vh, st.font_size, vw, vh)) {
                        st.translate_x = tx;
                    }
                    if let Some(ty) = parts.get(1).and_then(|s| parse_length(s.trim(), vh, vh, st.font_size, vw, vh)) {
                        st.translate_y = ty;
                    }
                }
                if let Some(inner) = func_arg(&v, "translatex(") {
                    if let Some(tx) = parse_length(inner.trim(), vw, vh, st.font_size, vw, vh) {
                        st.translate_x = tx;
                    }
                }
                if let Some(inner) = func_arg(&v, "translatey(") {
                    if let Some(ty) = parse_length(inner.trim(), vh, vh, st.font_size, vw, vh) {
                        st.translate_y = ty;
                    }
                }
            }
        }
        "pointer-events" => st.pointer_events_none = v == "none",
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
        "overflow" | "overflow-x" | "overflow-y" => {
            st.overflow_hidden = v.contains("hidden") || v.contains("clip");
            st.overflow = match v.as_str() {
                "hidden" => Cow::Borrowed("hidden"),
                "clip" => Cow::Borrowed("clip"),
                "scroll" => Cow::Borrowed("scroll"),
                "auto" => Cow::Borrowed("auto"),
                "visible" => Cow::Borrowed("visible"),
                _ => Cow::Owned(v),
            };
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

fn parse_align(v: &str) -> Option<AlignItems> {
    match v {
        "stretch" => Some(AlignItems::Stretch),
        "flex-start" | "start" | "self-start" => Some(AlignItems::FlexStart),
        "flex-end" | "end" | "self-end" => Some(AlignItems::FlexEnd),
        "center" => Some(AlignItems::Center),
        "baseline" => Some(AlignItems::Baseline),
        _ => None,
    }
}

fn func_arg<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let idx = s.find(prefix)?;
    let rest = &s[idx + prefix.len()..];
    let end = rest.find(')')?;
    Some(&rest[..end])
}

/// Splits a CSS value by whitespace without breaking `calc(...)`, `rgb(...)`, or `repeat(...)`.
fn split_top_level_ws(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                depth = (depth - 1).max(0);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

fn split_top_level_comma(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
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

fn parse_grid_tracks(v: &str, vw: f32, vh: f32, font_size: f32) -> Vec<GridTrack> {
    let mut tracks = Vec::new();
    for tok in split_top_level_ws(v) {
        if let Some(inner) = tok.strip_prefix("repeat(").and_then(|s| s.strip_suffix(')')) {
            let parts = split_top_level_comma(inner);
            if parts.len() == 2 {
                let count = parts[0].trim().parse::<usize>().unwrap_or(1).clamp(1, 24);
                let sub = parse_grid_tracks(parts[1], vw, vh, font_size);
                for _ in 0..count {
                    tracks.extend_from_slice(&sub);
                    if tracks.len() >= 24 {
                        tracks.truncate(24);
                        return tracks;
                    }
                }
                continue;
            }
        }
        if let Some(inner) = tok.strip_prefix("minmax(").and_then(|s| s.strip_suffix(')')) {
            let parts = split_top_level_comma(inner);
            if let Some(max_part) = parts.get(1) {
                if let Some(t) = parse_single_track(max_part, vw, vh, font_size) {
                    tracks.push(t);
                    continue;
                }
            }
        }
        if let Some(t) = parse_single_track(tok, vw, vh, font_size) {
            tracks.push(t);
        }
        if tracks.len() >= 24 {
            break;
        }
    }
    tracks
}

fn parse_single_track(tok: &str, vw: f32, vh: f32, font_size: f32) -> Option<GridTrack> {
    let t = tok.trim();
    if let Some(fr) = t.strip_suffix("fr") {
        return fr.trim().parse::<f32>().ok().map(|n| GridTrack::Fr(n.max(0.01)));
    }
    if let Some(pct) = t.strip_suffix('%') {
        return pct.trim().parse::<f32>().ok().map(|n| GridTrack::Pct(n.max(0.0)));
    }
    if t == "auto" || t == "min-content" || t == "max-content" || t == "fit-content" {
        return Some(GridTrack::Auto);
    }
    parse_length(t, vw, vh, font_size, vw, vh).map(|px| GridTrack::Px(px.max(0.0)))
}

fn parse_length(
    v: &str,
    basis: f32,
    basis_h: f32,
    font_size: f32,
    vw: f32,
    vh: f32,
) -> Option<f32> {
    let v = v.trim();
    if v == "0" {
        return Some(0.0);
    }
    if v == "auto" || v == "none" || v == "inherit" || v == "initial" {
        return None;
    }
    if let Some(inner) = v.strip_prefix("calc(").and_then(|s| s.strip_suffix(')')) {
        return eval_calc(inner, basis, basis_h, font_size, vw, vh, 0);
    }
    if let Some(inner) = v.strip_prefix("min(").and_then(|s| s.strip_suffix(')')) {
        return split_top_level_comma(inner)
            .into_iter()
            .filter_map(|p| eval_calc(p, basis, basis_h, font_size, vw, vh, 0))
            .reduce(f32::min);
    }
    if let Some(inner) = v.strip_prefix("max(").and_then(|s| s.strip_suffix(')')) {
        return split_top_level_comma(inner)
            .into_iter()
            .filter_map(|p| eval_calc(p, basis, basis_h, font_size, vw, vh, 0))
            .reduce(f32::max);
    }
    if let Some(inner) = v.strip_prefix("clamp(").and_then(|s| s.strip_suffix(')')) {
        let parts = split_top_level_comma(inner);
        if parts.len() == 3 {
            let min_v = eval_calc(parts[0], basis, basis_h, font_size, vw, vh, 0)?;
            let pref = eval_calc(parts[1], basis, basis_h, font_size, vw, vh, 0)?;
            let max_v = eval_calc(parts[2], basis, basis_h, font_size, vw, vh, 0)?;
            return Some(pref.max(min_v).min(max_v));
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
        return pct.trim().parse::<f32>().ok().map(|n| basis * (n / 100.0));
    }
    if let Some(n) = v.strip_suffix("vmin") {
        return n.trim().parse::<f32>().ok().map(|x| vw.min(vh) * (x / 100.0));
    }
    if let Some(n) = v.strip_suffix("vmax") {
        return n.trim().parse::<f32>().ok().map(|x| vw.max(vh) * (x / 100.0));
    }
    if let Some(n) = v.strip_suffix("vw") {
        return n.trim().parse::<f32>().ok().map(|x| vw * (x / 100.0));
    }
    if let Some(n) = v.strip_suffix("vh") {
        return n.trim().parse::<f32>().ok().map(|x| vh * (x / 100.0));
    }
    v.parse().ok()
}

/// Recursive-descent CSS math evaluator supporting `+`, `-`, `*`, `/`, and nested parens.
fn eval_calc(
    expr: &str,
    basis: f32,
    basis_h: f32,
    font_size: f32,
    vw: f32,
    vh: f32,
    depth: usize,
) -> Option<f32> {
    if depth > 8 {
        return None;
    }
    let expr = expr.trim();
    // Split on lowest-precedence `+` / `-` outside parens (with surrounding whitespace per CSS spec,
    // or binary operator after a digit/unit/`)`)
    let bytes = expr.as_bytes();
    let mut pdepth = 0i32;
    for i in (0..bytes.len()).rev() {
        match bytes[i] {
            b')' => pdepth += 1,
            b'(' => pdepth -= 1,
            b'+' | b'-' if pdepth == 0 && i > 0 => {
                let prev = bytes[i - 1];
                let next = bytes.get(i + 1).copied().unwrap_or(b' ');
                if prev.is_ascii_whitespace() && next.is_ascii_whitespace() {
                    let lhs = eval_calc(&expr[..i], basis, basis_h, font_size, vw, vh, depth + 1)?;
                    let rhs = eval_calc(&expr[i + 1..], basis, basis_h, font_size, vw, vh, depth + 1)?;
                    return Some(if bytes[i] == b'+' { lhs + rhs } else { lhs - rhs });
                }
            }
            _ => {}
        }
    }
    pdepth = 0;
    for i in (0..bytes.len()).rev() {
        match bytes[i] {
            b')' => pdepth += 1,
            b'(' => pdepth -= 1,
            b'*' | b'/' if pdepth == 0 && i > 0 => {
                let lhs = eval_calc(&expr[..i], basis, basis_h, font_size, vw, vh, depth + 1)?;
                let rhs = eval_calc(&expr[i + 1..], basis, basis_h, font_size, vw, vh, depth + 1)?;
                return if bytes[i] == b'*' {
                    Some(lhs * rhs)
                } else if rhs.abs() > 1e-6 {
                    Some(lhs / rhs)
                } else {
                    None
                };
            }
            _ => {}
        }
    }
    if let Some(inner) = expr.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        return eval_calc(inner, basis, basis_h, font_size, vw, vh, depth + 1);
    }
    parse_length(expr, basis, basis_h, font_size, vw, vh)
}

fn parse_edges(v: &str, vw: f32, vh: f32, font_size: f32) -> Option<Edges> {
    let toks = split_top_level_ws(v);
    parse_edges_opt(&toks, vw, vh, font_size)
}

fn parse_edges_opt(toks: &[&str], vw: f32, vh: f32, font_size: f32) -> Option<Edges> {
    if toks.is_empty() {
        return None;
    }
    let vals: Vec<f32> = toks
        .iter()
        .map(|t| {
            if *t == "auto" {
                0.0
            } else {
                parse_length(t, vw, vh, font_size, vw, vh).unwrap_or(0.0)
            }
        })
        .collect();
    match vals.as_slice() {
        [a] => Some(Edges { top: *a, right: *a, bottom: *a, left: *a }),
        [v, h] => Some(Edges { top: *v, right: *h, bottom: *v, left: *h }),
        [t, h, b] => Some(Edges { top: *t, right: *h, bottom: *b, left: *h }),
        [t, r, b, l, ..] => Some(Edges { top: *t, right: *r, bottom: *b, left: *l }),
        _ => None,
    }
}

fn parse_color_with_current(v: &str, current: Color) -> Option<Color> {
    if v.trim().eq_ignore_ascii_case("currentcolor") {
        return Some(current);
    }
    parse_color(v)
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
        "pink" => Some(Color { r: 236, g: 72, b: 153, a: 255 }),
        "indigo" => Some(Color { r: 99, g: 102, b: 241, a: 255 }),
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

#[cfg(test)]
mod tests {
    use super::*;
    use nero_dom::parse_html;

    #[test]
    fn css_calc_clamp_media_dark_and_quote_safe_decls() {
        let doc = parse_html(
            r#"<html><head><style>
              :root { --Brand: #123456; --pad: 12px; }
              .box {
                width: calc(100% - 2rem * 2);
                font-size: clamp(14px, 2vw, 22px);
                padding: var(--pad) 20px;
                background: url("data:image/svg+xml;utf8,<svg/>") #ffffff;
                border: 2px solid var(--Brand);
                border-radius: 8px;
                flex: 2 1 120px;
                margin: 0 auto;
                grid-template-columns: 200px repeat(2, 1fr);
              }
              @media (prefers-color-scheme: dark) {
                .box { color: #fafafa; }
              }
            </style></head><body><div id="b" class="box">Hi</div></body></html>"#,
        );
        let box_id = doc.get_element_by_id("b").unwrap();

        let vp_light = Viewport::default();
        let st_light = StyleEngine::compute(&doc, &[], vp_light);
        let b = st_light.get(box_id).unwrap();
        assert_eq!(b.width, Some(1280.0 - 64.0));
        assert_eq!(b.font_size, 22.0); // 2vw of 1280 = 25.6 -> clamped to 22
        assert_eq!(b.padding.top, 12.0);
        assert_eq!(b.padding.right, 20.0);
        assert_eq!(b.background_color, Color::WHITE);
        assert_eq!(b.border_color, Color { r: 0x12, g: 0x34, b: 0x56, a: 255 });
        assert_eq!(b.border_radius, 8.0);
        assert_eq!(b.flex_grow, 2.0);
        assert_eq!(b.flex_basis, Some(120.0));
        assert!(b.margin_auto_left && b.margin_auto_right);
        assert_eq!(b.grid_template_columns.len(), 3);
        assert_eq!(b.color, Color::BLACK);

        let vp_dark = Viewport { prefers_dark: true, ..Viewport::default() };
        let st_dark = StyleEngine::compute(&doc, &[], vp_dark);
        let bd = st_dark.get(box_id).unwrap();
        assert_eq!(bd.color, Color { r: 0xfa, g: 0xfa, b: 0xfa, a: 255 });
    }

    #[test]
    fn pseudo_elements_keyframes_aspect_ratio_and_grid_areas() {
        let css = r#"
          @keyframes fadeIn { from { opacity: 0; } to { opacity: 1; } }
          .badge::before { content: "NEW: "; color: #ff0000; }
          .badge::after { content: attr(data-tag); }
          .video { width: 320px; aspect-ratio: 16 / 9; overflow: hidden; }
          .shell { display: grid; grid-template-areas: "hdr hdr" "nav main"; }
          .hdr { grid-area: hdr; }
        "#;
        let sheet = Arc::new(Stylesheet::parse(css));
        assert!(sheet.keyframes.contains_key("fadeIn"));
        assert_eq!(sheet.keyframes["fadeIn"].len(), 2);

        let doc = parse_html(
            r#"<html><body>
              <span id="bg" class="badge" data-tag="!">Item</span>
              <div id="vid" class="video"></div>
              <div id="sh" class="shell"><header id="h" class="hdr">Top</header></div>
            </body></html>"#,
        );
        let st = StyleEngine::compute(&doc, &[sheet], Viewport::default());
        let bg = doc.get_element_by_id("bg").unwrap();
        assert_eq!(st.before(bg).unwrap().content.as_deref(), Some("NEW: "));
        assert_eq!(st.after(bg).unwrap().content.as_deref(), Some("!"));
        let vid = st.get(doc.get_element_by_id("vid").unwrap()).unwrap();
        assert!((vid.aspect_ratio.unwrap() - (16.0 / 9.0)).abs() < 0.01);
        assert_eq!(vid.overflow.as_ref(), "hidden");
        let sh = st.get(doc.get_element_by_id("sh").unwrap()).unwrap();
        assert_eq!(sh.grid_template_areas.len(), 2);
        assert_eq!(sh.grid_template_areas[0], vec!["hdr", "hdr"]);
        let h = st.get(doc.get_element_by_id("h").unwrap()).unwrap();
        assert_eq!(h.grid_area.as_deref(), Some("hdr"));
    }
}
