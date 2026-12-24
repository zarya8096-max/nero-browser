use nero_core::{sym, Viewport};
use nero_dom::{Document, NodeId, NodeKind};
use nero_style::{
    AlignItems, ComputedStyle, Display, FlexDirection, FlexWrap, GridTrack, JustifyContent,
    Position, StyleTree, TextAlign, Visibility, WhiteSpace,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct BoxRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl BoxRect {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.width && py >= self.y && py <= self.y + self.height
    }

    pub fn intersects_viewport(&self, vp: Viewport) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && self.x + self.width > 0.0
            && self.y + self.height > 0.0
            && self.x < vp.width as f32
            && self.y < vp.height as f32
    }

    /// CDP quad format: `[x1, y1, x2, y2, x3, y3, x4, y4]`.
    pub fn to_cdp_quad(&self) -> [f32; 8] {
        [
            self.x,
            self.y,
            self.x + self.width,
            self.y,
            self.x + self.width,
            self.y + self.height,
            self.x,
            self.y + self.height,
        ]
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct BoxModel {
    pub content: BoxRect,
    pub padding: BoxRect,
    pub border: BoxRect,
    pub margin: BoxRect,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct LayoutBox {
    pub node: NodeId,
    pub rect: BoxRect,
    pub box_model: BoxModel,
    pub visible: bool,
    pub in_viewport: bool,
    pub z_index: i32,
}

/// Headless Blink-aligned Box Layout Engine supporting:
/// - CSS Flexbox Level 1 (`flex-direction`, `flex-wrap`, `flex-grow`, `flex-shrink`,
///   `flex-basis`, `justify-content`, `align-items`, `align-self`, `order`, `row-gap`/`column-gap`)
/// - CSS Grid track sizing (`px`, `%`, `fr`, `auto`, `repeat()`, `grid-column: span N`)
/// - Block flow with vertical margin collapsing & `margin: 0 auto` horizontal centering
/// - Inline formatting context with horizontal line boxes & `text-align`
/// - Table column alignment across `thead`/`tbody`/`tfoot`/`tr`/`td`/`th` (incl. `colspan`)
/// - Out-of-flow `position: absolute|fixed|sticky`, `transform: translate`, and `z-index` paint order
#[derive(Debug, Clone, Default)]
pub struct LayoutTree {
    pub boxes: HashMap<NodeId, LayoutBox>,
    pub paint_order: Vec<NodeId>,
    /// Generated `::before` (`is_after=false`) and `::after` (`is_after=true`) boxes.
    pub pseudo_boxes: Vec<(NodeId, bool, String, BoxRect)>,
    pub document_height: f32,
    pub viewport: Viewport,
}

impl LayoutTree {
    pub fn compute(doc: &Document, styles: &StyleTree, viewport: Viewport) -> Self {
        let mut tree = Self {
            boxes: HashMap::with_capacity(doc.node_count() / 2),
            paint_order: Vec::with_capacity(doc.node_count() / 2),
            pseudo_boxes: Vec::new(),
            document_height: viewport.height as f32,
            viewport,
        };

        if let Some(root) = doc.body().or_else(|| doc.document_element()) {
            let vp_rect = BoxRect {
                x: 0.0,
                y: 0.0,
                width: viewport.width as f32,
                height: viewport.height as f32,
            };
            let height = tree.layout_node(doc, styles, root, 0.0, 0.0, vp_rect.width, vp_rect, None, 0);
            tree.document_height = height.max(viewport.height as f32);
        }

        // Stable z-index paint ordering while preserving DOM order within the same stacking level
        let mut order_with_idx: Vec<(i32, usize, NodeId)> = tree
            .paint_order
            .iter()
            .enumerate()
            .map(|(idx, &id)| (tree.boxes.get(&id).map(|b| b.z_index).unwrap_or(0), idx, id))
            .collect();
        order_with_idx.sort_by_key(|&(z, idx, _)| (z, idx));
        tree.paint_order = order_with_idx.into_iter().map(|(_, _, id)| id).collect();

        tree.boxes.shrink_to_fit();
        tree.paint_order.shrink_to_fit();
        tree
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_node(
        &mut self,
        doc: &Document,
        styles: &StyleTree,
        id: NodeId,
        x: f32,
        y: f32,
        avail_w: f32,
        containing_block: BoxRect,
        forced_outer_w: Option<f32>,
        depth: usize,
    ) -> f32 {
        if depth > 128 {
            return 0.0;
        }
        let node = doc.node(id);
        if node.kind != NodeKind::Element {
            return 0.0;
        }
        let Some(st) = styles.get(id) else {
            return 0.0;
        };
        if st.display == Display::None {
            return 0.0;
        }

        let pad_x = st.padding.left + st.padding.right + st.border_width.left + st.border_width.right;
        let pad_y = st.padding.top + st.padding.bottom + st.border_width.top + st.border_width.bottom;

        let (intrinsic_w, intrinsic_h) = intrinsic_size(doc, id, st);

        let mut outer_w = if let Some(fw) = forced_outer_w {
            fw.max(0.0)
        } else if let Some(w) = st.width {
            if st.box_sizing_border_box { w } else { w + pad_x }
        } else if let Some(iw) = intrinsic_w {
            iw
        } else if matches!(st.display, Display::Inline | Display::InlineBlock) {
            let chars = estimate_text_chars(doc, id, 240);
            ((chars as f32 * st.font_size * 0.56) + pad_x).clamp(8.0, avail_w.max(8.0))
        } else {
            (avail_w - st.margin.left - st.margin.right).max(0.0)
        };

        if let Some(min_w) = st.min_width {
            outer_w = outer_w.max(if st.box_sizing_border_box { min_w } else { min_w + pad_x });
        }
        if let Some(max_w) = st.max_width {
            outer_w = outer_w.min(if st.box_sizing_border_box { max_w } else { max_w + pad_x });
        }

        // Resolve `margin: 0 auto` horizontal centering for in-flow block boxes
        let mut effective_ml = st.margin.left;
        let mut effective_mr = st.margin.right;
        if forced_outer_w.is_none()
            && !matches!(st.position, Position::Absolute | Position::Fixed)
            && !matches!(st.display, Display::Inline | Display::InlineBlock)
        {
            let free = (avail_w - outer_w).max(0.0);
            if st.margin_auto_left && st.margin_auto_right {
                effective_ml = free * 0.5;
                effective_mr = free * 0.5;
            } else if st.margin_auto_left {
                effective_ml = free;
            }
        }

        let vp_w = self.viewport.width as f32;
        let vp_h = self.viewport.height as f32;

        let mut pos_x = match st.position {
            Position::Fixed => {
                if let Some(l) = st.left {
                    l
                } else if let Some(r) = st.right {
                    (vp_w - outer_w - r).max(0.0)
                } else {
                    x
                }
            }
            Position::Absolute => {
                if let Some(l) = st.left {
                    containing_block.x + l
                } else if let Some(r) = st.right {
                    containing_block.x + (containing_block.width - outer_w - r).max(0.0)
                } else {
                    x + effective_ml
                }
            }
            Position::Relative | Position::Sticky => {
                x + effective_ml + st.left.unwrap_or(0.0) - st.right.unwrap_or(0.0)
            }
            Position::Static => x + effective_ml,
        };
        let mut pos_y = match st.position {
            Position::Fixed => {
                if let Some(t) = st.top {
                    t
                } else if let Some(b) = st.bottom {
                    (vp_h - st.height.unwrap_or(40.0) - b).max(0.0)
                } else {
                    y
                }
            }
            Position::Absolute => {
                if let Some(t) = st.top {
                    containing_block.y + t
                } else if let Some(b) = st.bottom {
                    containing_block.y + (containing_block.height - st.height.unwrap_or(40.0) - b).max(0.0)
                } else {
                    y + st.margin.top
                }
            }
            Position::Relative | Position::Sticky => {
                y + st.margin.top + st.top.unwrap_or(0.0) - st.bottom.unwrap_or(0.0)
            }
            Position::Static => y + st.margin.top,
        };

        pos_x += st.translate_x;
        pos_y += st.translate_y;

        let inner_x = pos_x + st.border_width.left + st.padding.left;
        let inner_y = pos_y + st.border_width.top + st.padding.top;
        let inner_w = (outer_w - pad_x).max(0.0);

        let child_cb = if st.position != Position::Static {
            BoxRect {
                x: pos_x,
                y: pos_y,
                width: outer_w,
                height: st.height.unwrap_or(containing_block.height),
            }
        } else {
            containing_block
        };

        self.paint_order.push(id);

        let content_end_y = if st.display == Display::Flex {
            self.layout_flex(doc, styles, id, st, inner_x, inner_y, inner_w, child_cb, depth)
        } else if st.display == Display::Grid {
            self.layout_grid(doc, styles, id, st, inner_x, inner_y, inner_w, child_cb, depth)
        } else if st.display == Display::Table {
            self.layout_table(doc, styles, id, st, inner_x, inner_y, inner_w, child_cb, depth)
        } else {
            self.layout_flow(doc, styles, id, st, inner_x, inner_y, inner_w, child_cb, depth)
        };

        let content_h = (content_end_y - inner_y).max(intrinsic_h.unwrap_or(0.0));
        let mut outer_h = if let Some(h) = st.height {
            if st.box_sizing_border_box { h } else { h + pad_y }
        } else if let Some(ar) = st.aspect_ratio {
            let content_w = (outer_w - pad_x).max(0.0);
            ((content_w / ar).max(content_h) + pad_y).max(intrinsic_h.unwrap_or(0.0))
        } else {
            (content_h + pad_y).max(intrinsic_h.unwrap_or(0.0))
        };
        if let Some(before_st) = styles.before(id) {
            if let Some(ref txt) = before_st.content {
                let bh = before_st.line_height.max(14.0);
                let bw = (txt.chars().count() as f32 * before_st.font_size * 0.56).min(inner_w.max(8.0));
                self.pseudo_boxes.push((id, false, txt.clone(), BoxRect { x: inner_x, y: inner_y, width: bw, height: bh }));
            }
        }
        if let Some(after_st) = styles.after(id) {
            if let Some(ref txt) = after_st.content {
                let ah = after_st.line_height.max(14.0);
                let aw = (txt.chars().count() as f32 * after_st.font_size * 0.56).min(inner_w.max(8.0));
                self.pseudo_boxes.push((id, true, txt.clone(), BoxRect { x: inner_x, y: (inner_y + content_h - ah).max(inner_y), width: aw, height: ah }));
            }
        }
        if let Some(min_h) = st.min_height {
            outer_h = outer_h.max(if st.box_sizing_border_box { min_h } else { min_h + pad_y });
        }
        if let Some(max_h) = st.max_height {
            outer_h = outer_h.min(if st.box_sizing_border_box { max_h } else { max_h + pad_y });
        }

        // If `position: absolute|fixed` had `bottom` without `top`, finalize Y offset now that height is known
        if st.top.is_none() && st.bottom.is_some() {
            let new_y = match st.position {
                Position::Fixed => (vp_h - outer_h - st.bottom.unwrap_or(0.0)).max(0.0),
                Position::Absolute => {
                    containing_block.y + (containing_block.height - outer_h - st.bottom.unwrap_or(0.0)).max(0.0)
                }
                _ => pos_y,
            };
            let dy = new_y - pos_y;
            if dy.abs() > 0.1 {
                pos_y = new_y;
                self.shift_descendants(doc, id, 0.0, dy);
            }
        }

        let border = BoxRect {
            x: pos_x,
            y: pos_y,
            width: outer_w,
            height: outer_h,
        };
        let padding = BoxRect {
            x: pos_x + st.border_width.left,
            y: pos_y + st.border_width.top,
            width: (outer_w - st.border_width.left - st.border_width.right).max(0.0),
            height: (outer_h - st.border_width.top - st.border_width.bottom).max(0.0),
        };
        let content = BoxRect {
            x: pos_x + st.border_width.left + st.padding.left,
            y: pos_y + st.border_width.top + st.padding.top,
            width: inner_w,
            height: (outer_h - pad_y).max(0.0),
        };
        let margin = BoxRect {
            x: pos_x - effective_ml,
            y: pos_y - st.margin.top,
            width: outer_w + effective_ml + effective_mr,
            height: outer_h + st.margin.top + st.margin.bottom,
        };

        let visible = st.visibility == Visibility::Visible
            && !st.visually_hidden
            && st.opacity > 0.01
            && outer_w > 0.0
            && outer_h > 0.0;

        self.boxes.insert(
            id,
            LayoutBox {
                node: id,
                rect: border,
                box_model: BoxModel {
                    content,
                    padding,
                    border,
                    margin,
                },
                visible,
                in_viewport: visible && border.intersects_viewport(self.viewport),
                z_index: st.z_index,
            },
        );

        outer_h + st.margin.top + st.margin.bottom
    }

    /// Block & inline formatting context with vertical margin collapsing and text-align.
    #[allow(clippy::too_many_arguments)]
    fn layout_flow(
        &mut self,
        doc: &Document,
        styles: &StyleTree,
        parent: NodeId,
        st: &ComputedStyle,
        inner_x: f32,
        inner_y: f32,
        inner_w: f32,
        child_cb: BoxRect,
        depth: usize,
    ) -> f32 {
        let mut cursor_x = inner_x;
        let mut cursor_y = inner_y;
        let mut row_h = 0.0f32;
        let mut line_items: Vec<NodeId> = Vec::new();
        let mut prev_block_mb = 0.0f32;
        let mut had_block = false;

        let children: Vec<NodeId> = doc.children(parent).collect();
        let flush_line = |tree: &mut Self, items: &mut Vec<NodeId>, cx: &mut f32, cy: &mut f32, rh: &mut f32| {
            if *rh > 0.0 || !items.is_empty() {
                if !items.is_empty() && st.text_align != TextAlign::Left {
                    let used = (*cx - inner_x).max(0.0);
                    let extra = (inner_w - used).max(0.0);
                    let dx = match st.text_align {
                        TextAlign::Center => extra * 0.5,
                        TextAlign::Right => extra,
                        _ => 0.0,
                    };
                    if dx > 0.5 {
                        for &item_id in items.iter() {
                            tree.shift_subtree(doc, item_id, dx, 0.0);
                        }
                    }
                }
                *cy += *rh;
                *cx = inner_x;
                *rh = 0.0;
                items.clear();
            }
        };

        for child in children {
            let cn = doc.node(child);
            match cn.kind {
                NodeKind::Text => {
                    let raw = doc.node_text(child);
                    let t = if st.white_space == WhiteSpace::Pre || st.white_space == WhiteSpace::PreWrap {
                        raw
                    } else {
                        raw.trim()
                    };
                    if t.is_empty() {
                        continue;
                    }
                    had_block = false;
                    prev_block_mb = 0.0;
                    let char_w = (st.font_size * 0.56).max(4.0);
                    if st.white_space == WhiteSpace::Pre {
                        let line_cnt = t.lines().count().max(1) as f32;
                        cursor_y += row_h;
                        row_h = 0.0;
                        cursor_x = inner_x;
                        cursor_y += line_cnt * st.line_height;
                    } else if st.white_space == WhiteSpace::Nowrap {
                        let tw = t.chars().count() as f32 * char_w;
                        cursor_x += tw + 4.0;
                        row_h = row_h.max(st.line_height);
                    } else {
                        let tw = t.chars().count() as f32 * char_w;
                        if cursor_x + tw <= inner_x + inner_w || inner_w <= 0.0 {
                            cursor_x += tw + 4.0;
                            row_h = row_h.max(st.line_height);
                        } else {
                            let chars_per_line = (inner_w / char_w).max(1.0);
                            let lines = (t.chars().count() as f32 / chars_per_line).ceil().max(1.0);
                            flush_line(self, &mut line_items, &mut cursor_x, &mut cursor_y, &mut row_h);
                            cursor_y += lines * st.line_height;
                        }
                    }
                }
                NodeKind::Element => {
                    let Some(cst) = styles.get(child) else {
                        continue;
                    };
                    if cst.display == Display::None {
                        continue;
                    }
                    // Out-of-flow elements do not advance normal flow cursor
                    if matches!(cst.position, Position::Absolute | Position::Fixed) {
                        self.layout_node(doc, styles, child, inner_x, cursor_y, inner_w, child_cb, None, depth + 1);
                        continue;
                    }
                    if matches!(cst.display, Display::Inline | Display::InlineBlock) {
                        had_block = false;
                        prev_block_mb = 0.0;
                        let est_w = cst.width.unwrap_or_else(|| {
                            intrinsic_size(doc, child, cst).0.unwrap_or_else(|| {
                                let pad = cst.padding.left + cst.padding.right + cst.border_width.left + cst.border_width.right;
                                (estimate_text_chars(doc, child, 160) as f32 * cst.font_size * 0.56 + pad)
                                    .min(inner_w)
                            })
                        });
                        if st.white_space != WhiteSpace::Nowrap
                            && cursor_x + est_w > inner_x + inner_w
                            && cursor_x > inner_x
                        {
                            flush_line(self, &mut line_items, &mut cursor_x, &mut cursor_y, &mut row_h);
                        }
                        let ch = self.layout_node(doc, styles, child, cursor_x, cursor_y, inner_w, child_cb, None, depth + 1);
                        let actual_w = self.boxes.get(&child).map(|b| b.rect.width).unwrap_or(est_w);
                        cursor_x += actual_w + cst.margin.left + cst.margin.right + 4.0;
                        row_h = row_h.max(ch);
                        line_items.push(child);
                    } else {
                        flush_line(self, &mut line_items, &mut cursor_x, &mut cursor_y, &mut row_h);
                        // Standard CSS vertical margin collapsing between adjacent normal-flow blocks
                        let collapse = if had_block {
                            prev_block_mb.min(cst.margin.top).max(0.0)
                        } else {
                            0.0
                        };
                        let y_start = cursor_y - collapse;
                        let ch = self.layout_node(doc, styles, child, inner_x, y_start, inner_w, child_cb, None, depth + 1);
                        cursor_y = y_start + ch;
                        prev_block_mb = cst.margin.bottom.max(0.0);
                        had_block = true;
                    }
                }
                _ => {}
            }
        }
        flush_line(self, &mut line_items, &mut cursor_x, &mut cursor_y, &mut row_h);
        cursor_y
    }

    /// CSS Flexbox Level 1 layout (`row`/`row-reverse`/`column`/`column-reverse`, `wrap`,
    /// `order`, `flex-basis`, `flex-grow`, `flex-shrink`, `justify-content`, `align-items`, `align-self`).
    #[allow(clippy::too_many_arguments)]
    fn layout_flex(
        &mut self,
        doc: &Document,
        styles: &StyleTree,
        parent: NodeId,
        st: &ComputedStyle,
        inner_x: f32,
        inner_y: f32,
        inner_w: f32,
        child_cb: BoxRect,
        depth: usize,
    ) -> f32 {
        let mut items: Vec<(i32, usize, NodeId)> = Vec::new();
        for (idx, child) in doc.children(parent).enumerate() {
            let cn = doc.node(child);
            if cn.kind != NodeKind::Element {
                continue;
            }
            let Some(cst) = styles.get(child) else {
                continue;
            };
            if cst.display == Display::None {
                continue;
            }
            if matches!(cst.position, Position::Absolute | Position::Fixed) {
                self.layout_node(doc, styles, child, inner_x, inner_y, inner_w, child_cb, None, depth + 1);
                continue;
            }
            items.push((cst.order, idx, child));
        }
        if items.is_empty() {
            return inner_y;
        }
        items.sort_by_key(|&(ord, idx, _)| (ord, idx));
        let ordered: Vec<NodeId> = items.into_iter().map(|(_, _, id)| id).collect();

        let is_row = matches!(st.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
        let is_rev = matches!(
            st.flex_direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let col_gap = st.column_gap;
        let row_gap = st.row_gap;

        if !is_row {
            // Column flex container
            let mut cursor_y = inner_y;
            let iter: Box<dyn Iterator<Item = &NodeId>> = if is_rev {
                Box::new(ordered.iter().rev())
            } else {
                Box::new(ordered.iter())
            };
            let mut first = true;
            for &child in iter {
                if !first {
                    cursor_y += row_gap;
                }
                first = false;
                let cst = styles.get(child).unwrap();
                let align = cst.align_self.unwrap_or(st.align_items);
                let forced_w = if align == AlignItems::Stretch && cst.width.is_none() {
                    Some((inner_w - cst.margin.left - cst.margin.right).max(0.0))
                } else {
                    None
                };
                let ch = self.layout_node(doc, styles, child, inner_x, cursor_y, inner_w, child_cb, forced_w, depth + 1);
                let cw = self.boxes.get(&child).map(|b| b.rect.width).unwrap_or(0.0);
                let dx = match align {
                    AlignItems::Center => ((inner_w - cw) * 0.5).max(0.0),
                    AlignItems::FlexEnd => (inner_w - cw).max(0.0),
                    _ => 0.0,
                };
                if dx > 0.5 {
                    self.shift_subtree(doc, child, dx, 0.0);
                }
                cursor_y += ch;
            }
            return cursor_y;
        }

        // Row flex container: measure base main size per child
        struct FlexItem {
            id: NodeId,
            base_w: f32,
            grow: f32,
            shrink: f32,
            align: AlignItems,
        }
        let mut measured: Vec<FlexItem> = Vec::with_capacity(ordered.len());
        for &child in &ordered {
            let cst = styles.get(child).unwrap();
            let pad_x = cst.padding.left + cst.padding.right + cst.border_width.left + cst.border_width.right;
            let base_w = if let Some(fb) = cst.flex_basis {
                if cst.box_sizing_border_box { fb } else { fb + pad_x }
            } else if let Some(w) = cst.width {
                if cst.box_sizing_border_box { w } else { w + pad_x }
            } else if let Some(iw) = intrinsic_size(doc, child, cst).0 {
                iw
            } else {
                let chars = estimate_text_chars(doc, child, 120);
                ((chars as f32 * cst.font_size * 0.56) + pad_x)
                    .clamp(32.0, inner_w.max(32.0))
            };
            measured.push(FlexItem {
                id: child,
                base_w: base_w + cst.margin.left + cst.margin.right,
                grow: cst.flex_grow,
                shrink: cst.flex_shrink,
                align: cst.align_self.unwrap_or(st.align_items),
            });
        }

        // Partition into lines (`flex-wrap: wrap`)
        let mut lines: Vec<Vec<FlexItem>> = Vec::new();
        let mut cur_line: Vec<FlexItem> = Vec::new();
        let mut line_w = 0.0f32;
        for item in measured {
            let gap_add = if cur_line.is_empty() { 0.0 } else { col_gap };
            if st.flex_wrap == FlexWrap::Wrap
                && !cur_line.is_empty()
                && line_w + gap_add + item.base_w > inner_w + 0.5
            {
                lines.push(std::mem::take(&mut cur_line));
                line_w = 0.0;
            }
            let gap_add = if cur_line.is_empty() { 0.0 } else { col_gap };
            line_w += gap_add + item.base_w;
            cur_line.push(item);
        }
        if !cur_line.is_empty() {
            lines.push(cur_line);
        }

        let mut cursor_y = inner_y;
        for (line_idx, mut line) in lines.into_iter().enumerate() {
            if line_idx > 0 {
                cursor_y += row_gap;
            }
            if is_rev {
                line.reverse();
            }
            let n = line.len();
            let total_gaps = col_gap * (n.saturating_sub(1)) as f32;
            let sum_base: f32 = line.iter().map(|i| i.base_w).sum();
            let free = inner_w - sum_base - total_gaps;

            let mut final_ws: Vec<f32> = line.iter().map(|i| i.base_w).collect();
            if free > 0.0 {
                let sum_grow: f32 = line.iter().map(|i| i.grow).sum();
                if sum_grow > 0.0 {
                    for (idx, it) in line.iter().enumerate() {
                        final_ws[idx] += free * (it.grow / sum_grow);
                    }
                }
            } else if free < 0.0 {
                let sum_shrink: f32 = line.iter().map(|i| i.shrink * i.base_w).sum();
                if sum_shrink > 0.0 {
                    for (idx, it) in line.iter().enumerate() {
                        let dec = (-free) * ((it.shrink * it.base_w) / sum_shrink);
                        final_ws[idx] = (final_ws[idx] - dec).max(16.0);
                    }
                }
            }

            let used_w: f32 = final_ws.iter().sum::<f32>() + total_gaps;
            let rem = (inner_w - used_w).max(0.0);
            let (mut x_pos, between_extra) = match st.justify_content {
                JustifyContent::FlexStart => (inner_x, 0.0),
                JustifyContent::FlexEnd => (inner_x + rem, 0.0),
                JustifyContent::Center => (inner_x + rem * 0.5, 0.0),
                JustifyContent::SpaceBetween => {
                    if n > 1 {
                        (inner_x, rem / (n - 1) as f32)
                    } else {
                        (inner_x, 0.0)
                    }
                }
                JustifyContent::SpaceAround => {
                    let step = rem / n.max(1) as f32;
                    (inner_x + step * 0.5, step)
                }
                JustifyContent::SpaceEvenly => {
                    let step = rem / (n + 1) as f32;
                    (inner_x + step, step)
                }
            };

            let mut line_h = 0.0f32;
            let mut placed: Vec<(NodeId, f32, AlignItems)> = Vec::with_capacity(n);
            for (idx, it) in line.iter().enumerate() {
                let cst = styles.get(it.id).unwrap();
                let target_outer = (final_ws[idx] - cst.margin.left - cst.margin.right).max(0.0);
                let ch = self.layout_node(
                    doc,
                    styles,
                    it.id,
                    x_pos,
                    cursor_y,
                    target_outer,
                    child_cb,
                    Some(target_outer),
                    depth + 1,
                );
                line_h = line_h.max(ch);
                placed.push((it.id, ch, it.align));
                x_pos += final_ws[idx] + col_gap + between_extra;
            }

            // Cross-axis alignment (`align-items` / `align-self`)
            for (cid, ch, align) in placed {
                let extra_h = (line_h - ch).max(0.0);
                if extra_h <= 0.5 {
                    continue;
                }
                match align {
                    AlignItems::Center => self.shift_subtree(doc, cid, 0.0, extra_h * 0.5),
                    AlignItems::FlexEnd => self.shift_subtree(doc, cid, 0.0, extra_h),
                    AlignItems::Stretch => {
                        if let Some(b) = self.boxes.get_mut(&cid) {
                            let cst = styles.get(cid).unwrap();
                            if cst.height.is_none() {
                                b.rect.height += extra_h;
                                b.box_model.border.height += extra_h;
                                b.box_model.padding.height += extra_h;
                                b.box_model.content.height += extra_h;
                                b.box_model.margin.height += extra_h;
                            }
                        }
                    }
                    _ => {}
                }
            }
            cursor_y += line_h;
        }
        cursor_y
    }

    /// CSS Grid layout supporting `px`, `%`, `fr`, `auto`, `repeat()`, and `grid-column: span N`.
    #[allow(clippy::too_many_arguments)]
    fn layout_grid(
        &mut self,
        doc: &Document,
        styles: &StyleTree,
        parent: NodeId,
        st: &ComputedStyle,
        inner_x: f32,
        inner_y: f32,
        inner_w: f32,
        child_cb: BoxRect,
        depth: usize,
    ) -> f32 {
        let col_gap = st.column_gap;
        let row_gap = st.row_gap;
        let cols = if !st.grid_template_areas.is_empty() {
            st.grid_template_areas
                .iter()
                .map(|r| r.len())
                .max()
                .unwrap_or(1)
                .max(st.grid_columns as usize)
        } else {
            st.grid_columns.max(1) as usize
        };
        let mut area_bounds: HashMap<&str, (usize, usize)> = HashMap::new();
        for row in &st.grid_template_areas {
            for (ci, name) in row.iter().enumerate() {
                if name == "." {
                    continue;
                }
                area_bounds
                    .entry(name.as_str())
                    .and_modify(|(c0, c1)| {
                        *c0 = (*c0).min(ci);
                        *c1 = (*c1).max(ci + 1);
                    })
                    .or_insert((ci, ci + 1));
            }
        }
        let avail_tracks = (inner_w - col_gap * cols.saturating_sub(1) as f32).max(0.0);

        let col_widths: Vec<f32> = if !st.grid_template_columns.is_empty() {
            let mut ws = vec![0.0f32; cols];
            let mut fixed = 0.0f32;
            let mut fr_sum = 0.0f32;
            for (i, tr) in st.grid_template_columns.iter().take(cols).enumerate() {
                match *tr {
                    GridTrack::Px(px) => {
                        ws[i] = px;
                        fixed += px;
                    }
                    GridTrack::Pct(pct) => {
                        let w = inner_w * (pct / 100.0);
                        ws[i] = w;
                        fixed += w;
                    }
                    GridTrack::Fr(fr) => fr_sum += fr,
                    GridTrack::Auto => fr_sum += 1.0,
                }
            }
            let rem = (avail_tracks - fixed).max(0.0);
            for (i, tr) in st.grid_template_columns.iter().take(cols).enumerate() {
                match *tr {
                    GridTrack::Fr(fr) => ws[i] = if fr_sum > 0.0 { rem * (fr / fr_sum) } else { 0.0 },
                    GridTrack::Auto => ws[i] = if fr_sum > 0.0 { rem * (1.0 / fr_sum) } else { 0.0 },
                    _ => {}
                }
            }
            ws
        } else {
            vec![(avail_tracks / cols as f32).max(16.0); cols]
        };

        let mut col_x = vec![inner_x; cols];
        for i in 1..cols {
            col_x[i] = col_x[i - 1] + col_widths[i - 1] + col_gap;
        }

        let mut cursor_y = inner_y;
        let mut col_idx = 0usize;
        let mut row_h = 0.0f32;
        let mut row_items: Vec<(NodeId, f32)> = Vec::new();

        for child in doc.children(parent) {
            if doc.node(child).kind != NodeKind::Element {
                continue;
            }
            let Some(cst) = styles.get(child) else {
                continue;
            };
            if cst.display == Display::None {
                continue;
            }
            if matches!(cst.position, Position::Absolute | Position::Fixed) {
                self.layout_node(doc, styles, child, inner_x, cursor_y, inner_w, child_cb, None, depth + 1);
                continue;
            }
            let mut span = (cst.grid_column_span.max(1) as usize).min(cols);
            let mut explicit_start = cst.grid_column_start;
            if let Some(ref area) = cst.grid_area {
                if let Some(&(c0, c1)) = area_bounds.get(area.as_str()) {
                    explicit_start = Some((c0 + 1) as u16);
                    span = (c1 - c0).clamp(1, cols);
                }
            }
            if let Some(start) = explicit_start {
                let target_col = (start.saturating_sub(1) as usize).min(cols - 1);
                if target_col < col_idx && !row_items.is_empty() {
                    self.stretch_grid_row(&row_items, row_h, styles);
                    cursor_y += row_h + row_gap;
                    row_h = 0.0;
                    row_items.clear();
                }
                col_idx = target_col;
            } else if col_idx + span > cols && col_idx > 0 {
                self.stretch_grid_row(&row_items, row_h, styles);
                cursor_y += row_h + row_gap;
                row_h = 0.0;
                col_idx = 0;
                row_items.clear();
            }

            let actual_span = span.min(cols - col_idx);
            let span_w: f32 = col_widths[col_idx..col_idx + actual_span].iter().sum::<f32>()
                + col_gap * actual_span.saturating_sub(1) as f32;
            let cx = col_x[col_idx];
            let ch = self.layout_node(
                doc,
                styles,
                child,
                cx,
                cursor_y,
                span_w,
                child_cb,
                Some((span_w - cst.margin.left - cst.margin.right).max(0.0)),
                depth + 1,
            );
            row_h = row_h.max(ch);
            row_items.push((child, ch));
            col_idx += actual_span;
            if col_idx >= cols {
                self.stretch_grid_row(&row_items, row_h, styles);
                cursor_y += row_h + row_gap;
                row_h = 0.0;
                col_idx = 0;
                row_items.clear();
            }
        }
        if !row_items.is_empty() {
            self.stretch_grid_row(&row_items, row_h, styles);
            cursor_y += row_h;
        }
        cursor_y
    }

    fn stretch_grid_row(&mut self, items: &[(NodeId, f32)], row_h: f32, styles: &StyleTree) {
        for &(cid, ch) in items {
            let extra = (row_h - ch).max(0.0);
            if extra <= 0.5 {
                continue;
            }
            if let Some(cst) = styles.get(cid) {
                if cst.height.is_none() {
                    if let Some(b) = self.boxes.get_mut(&cid) {
                        b.rect.height += extra;
                        b.box_model.border.height += extra;
                        b.box_model.padding.height += extra;
                        b.box_model.content.height += extra;
                        b.box_model.margin.height += extra;
                    }
                }
            }
        }
    }

    /// Unified column-aligned HTML `<table>` layout across `thead`/`tbody`/`tfoot`/`tr`/`td`/`th`.
    #[allow(clippy::too_many_arguments)]
    fn layout_table(
        &mut self,
        doc: &Document,
        styles: &StyleTree,
        table_id: NodeId,
        _st: &ComputedStyle,
        inner_x: f32,
        inner_y: f32,
        inner_w: f32,
        child_cb: BoxRect,
        depth: usize,
    ) -> f32 {
        let mut rows: Vec<NodeId> = Vec::new();
        for c in doc.children(table_id) {
            let tag = doc.node(c).tag;
            if tag == sym::TR {
                rows.push(c);
            } else if matches!(tag, sym::THEAD | sym::TBODY | sym::TFOOT) {
                for r in doc.children(c) {
                    if doc.node(r).tag == sym::TR {
                        rows.push(r);
                    }
                }
            }
        }
        if rows.is_empty() {
            return inner_y;
        }
        let max_cols = rows
            .iter()
            .map(|&r| {
                doc.children(r)
                    .filter(|&cell| matches!(doc.node(cell).tag, sym::TD | sym::TH))
                    .map(|cell| {
                        doc.get_attr_str(cell, "colspan")
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(1)
                            .max(1)
                    })
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(1)
            .clamp(1, 32);

        let col_w = (inner_w / max_cols as f32).max(24.0);
        let mut cursor_y = inner_y;
        for row_id in rows {
            self.paint_order.push(row_id);
            let mut cx = inner_x;
            let mut row_h = 0.0f32;
            let mut used_cols = 0usize;
            for cell in doc.children(row_id) {
                if !matches!(doc.node(cell).tag, sym::TD | sym::TH) {
                    continue;
                }
                let span = doc
                    .get_attr_str(cell, "colspan")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, max_cols.saturating_sub(used_cols).max(1));
                let cw = col_w * span as f32;
                let ch = self.layout_node(doc, styles, cell, cx, cursor_y, cw, child_cb, Some(cw), depth + 1);
                row_h = row_h.max(ch);
                cx += cw;
                used_cols += span;
            }
            let rect = BoxRect {
                x: inner_x,
                y: cursor_y,
                width: inner_w,
                height: row_h,
            };
            self.boxes.insert(
                row_id,
                LayoutBox {
                    node: row_id,
                    rect,
                    box_model: BoxModel {
                        content: rect,
                        padding: rect,
                        border: rect,
                        margin: rect,
                    },
                    visible: row_h > 0.0,
                    in_viewport: row_h > 0.0 && rect.intersects_viewport(self.viewport),
                    z_index: styles.get(row_id).map(|s| s.z_index).unwrap_or(0),
                },
            );
            cursor_y += row_h;
        }
        cursor_y
    }

    fn shift_subtree(&mut self, doc: &Document, id: NodeId, dx: f32, dy: f32) {
        if let Some(b) = self.boxes.get_mut(&id) {
            shift_box(b, dx, dy);
        }
        self.shift_descendants(doc, id, dx, dy);
    }

    fn shift_descendants(&mut self, doc: &Document, id: NodeId, dx: f32, dy: f32) {
        for desc in doc.descendants(id) {
            if desc != id {
                if let Some(b) = self.boxes.get_mut(&desc) {
                    shift_box(b, dx, dy);
                }
            }
        }
    }

    pub fn get(&self, id: NodeId) -> Option<&LayoutBox> {
        self.boxes.get(&id)
    }

    /// Hit-tests `(x, y)` in reverse z-index paint order (topmost visible element first).
    pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        let mut best: Option<(i32, usize, NodeId)> = None;
        for (order, &id) in self.paint_order.iter().enumerate() {
            if let Some(b) = self.boxes.get(&id) {
                if b.visible && b.rect.contains(x, y) {
                    let cand = (b.z_index, order, id);
                    if best.map(|prev| cand >= prev).unwrap_or(true) {
                        best = Some(cand);
                    }
                }
            }
        }
        best.map(|(_, _, id)| id)
    }

    pub fn memory_bytes(&self) -> usize {
        self.boxes.capacity() * (std::mem::size_of::<NodeId>() + std::mem::size_of::<LayoutBox>() + 8)
            + self.paint_order.capacity() * std::mem::size_of::<NodeId>()
    }
}

fn shift_box(b: &mut LayoutBox, dx: f32, dy: f32) {
    b.rect.x += dx;
    b.rect.y += dy;
    b.box_model.content.x += dx;
    b.box_model.content.y += dy;
    b.box_model.padding.x += dx;
    b.box_model.padding.y += dy;
    b.box_model.border.x += dx;
    b.box_model.border.y += dy;
    b.box_model.margin.x += dx;
    b.box_model.margin.y += dy;
}

fn intrinsic_size(doc: &Document, id: NodeId, st: &ComputedStyle) -> (Option<f32>, Option<f32>) {
    let tag = doc.node(id).tag;
    match tag {
        sym::INPUT => {
            let ty = doc.get_attr(id, sym::TYPE).unwrap_or("text");
            if ty.eq_ignore_ascii_case("checkbox") || ty.eq_ignore_ascii_case("radio") {
                (Some(18.0), Some(18.0))
            } else if ty.eq_ignore_ascii_case("submit") || ty.eq_ignore_ascii_case("button") {
                let label = doc.get_attr(id, sym::VALUE).unwrap_or("Submit");
                (Some((label.len() as f32 * 9.0 + 24.0).max(72.0)), Some(34.0))
            } else {
                (Some(220.0), Some(34.0))
            }
        }
        sym::TEXTAREA => (Some(280.0), Some(84.0)),
        sym::SELECT => (Some(180.0), Some(34.0)),
        sym::BUTTON => {
            let chars = estimate_text_chars(doc, id, 80);
            (Some((chars as f32 * st.font_size * 0.56 + 24.0).max(64.0)), Some(34.0))
        }
        sym::IMG => {
            let w = doc.get_attr(id, sym::WIDTH).and_then(|s| s.parse::<f32>().ok()).unwrap_or(120.0);
            let h = doc.get_attr(id, sym::HEIGHT).and_then(|s| s.parse::<f32>().ok()).unwrap_or(80.0);
            (Some(w), Some(h))
        }
        sym::IFRAME => {
            let w = doc.get_attr(id, sym::WIDTH).and_then(|s| s.parse::<f32>().ok()).unwrap_or(300.0);
            let h = doc.get_attr(id, sym::HEIGHT).and_then(|s| s.parse::<f32>().ok()).unwrap_or(150.0);
            (Some(w), Some(h))
        }
        sym::HR => (None, Some(2.0)),
        sym::BR => (Some(0.0), Some(st.line_height)),
        _ => (None, None),
    }
}

fn estimate_text_chars(doc: &Document, root: NodeId, cap: usize) -> usize {
    fn walk(doc: &Document, id: NodeId, acc: &mut usize, cap: usize, depth: usize) {
        if *acc >= cap || depth > 24 {
            return;
        }
        match doc.node(id).kind {
            NodeKind::Text => {
                *acc += doc.node_text(id).trim().chars().count();
            }
            NodeKind::Element => {
                let tag = doc.node(id).tag;
                if matches!(tag, sym::SCRIPT | sym::STYLE | sym::NOSCRIPT | sym::TEMPLATE) {
                    return;
                }
                for c in doc.children(id) {
                    walk(doc, c, acc, cap, depth + 1);
                    if *acc >= cap {
                        return;
                    }
                }
            }
            _ => {}
        }
    }
    let mut acc = 0usize;
    walk(doc, root, &mut acc, cap, 0);
    acc.min(cap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nero_dom::parse_html;
    use nero_style::StyleEngine;

    #[test]
    fn flexbox_grow_justify_wrap_and_order() {
        let doc = parse_html(
            r#"<html><head><style>
              .row { display: flex; width: 400px; gap: 10px; justify-content: space-between; align-items: center; }
              .a { flex-grow: 1; height: 40px; order: 2; }
              .b { flex-grow: 3; height: 80px; order: 1; }
            </style></head><body>
              <div id="r" class="row"><div id="a" class="a">A</div><div id="b" class="b">B</div></div>
            </body></html>"#,
        );
        let styles = StyleEngine::compute(&doc, &[], Viewport::default());
        let layout = LayoutTree::compute(&doc, &styles, Viewport::default());
        let ba = layout.get(doc.get_element_by_id("a").unwrap()).unwrap().rect;
        let bb = layout.get(doc.get_element_by_id("b").unwrap()).unwrap().rect;
        // `b` has order: 1 so it must appear left of `a` (order: 2)
        assert!(bb.x < ba.x, "expected b ({}) left of a ({})", bb.x, ba.x);
        // `b` has flex-grow: 3 vs `a` flex-grow: 1 so `b` must be noticeably wider
        assert!(bb.width > ba.width * 1.5, "expected b.width={} > a.width={}", bb.width, ba.width);
        // `align-items: center`: shorter `a` (40px) centered vertically inside 80px row
        assert!((ba.y - (bb.y + 20.0)).abs() < 1.0, "expected centered y: a={}, b={}", ba.y, bb.y);
    }

    #[test]
    fn grid_tracks_fr_span_and_margin_auto_centering() {
        let doc = parse_html(
            r#"<html><head><style>
              #wrap { width: 600px; margin: 0 auto; }
              #g { display: grid; grid-template-columns: 100px 1fr 2fr; column-gap: 10px; }
              #span { grid-column: span 2; }
            </style></head><body>
              <div id="wrap"><div id="g">
                <div id="c1">1</div><div id="c2">2</div><div id="c3">3</div>
                <div id="span">S</div><div id="c4">4</div>
              </div></div>
            </body></html>"#,
        );
        let styles = StyleEngine::compute(&doc, &[], Viewport::default());
        let layout = LayoutTree::compute(&doc, &styles, Viewport::default());
        let w = layout.get(doc.get_element_by_id("wrap").unwrap()).unwrap().rect;
        // Centered in 1280px viewport (body margin 8+8=16 -> inner 1264, centered x ≈ 340)
        assert!(w.x > 300.0 && w.x < 380.0, "expected centered wrap.x, got {}", w.x);
        let c1 = layout.get(doc.get_element_by_id("c1").unwrap()).unwrap().rect;
        let c2 = layout.get(doc.get_element_by_id("c2").unwrap()).unwrap().rect;
        let c3 = layout.get(doc.get_element_by_id("c3").unwrap()).unwrap().rect;
        let sp = layout.get(doc.get_element_by_id("span").unwrap()).unwrap().rect;
        assert!((c1.width - 100.0).abs() < 1.0);
        assert!((c3.width - c2.width * 2.0).abs() < 1.0);
        assert!(sp.width > c2.width + c1.width, "span should cover 2 tracks + gap");
    }

    #[test]
    fn table_columns_align_and_z_index_hit_test() {
        let doc = parse_html(
            r#"<html><head><style>
              #back { position: fixed; left: 0; top: 0; width: 100px; height: 100px; z-index: 1; }
              #front { position: fixed; left: 0; top: 0; width: 100px; height: 100px; z-index: 10; }
              table { width: 400px; }
            </style></head><body>
              <div id="front">F</div><div id="back">B</div>
              <table>
                <tr><th id="h1">A</th><th id="h2">B</th></tr>
                <tr><td id="d1">1</td><td id="d2">2</td></tr>
              </table>
            </body></html>"#,
        );
        let styles = StyleEngine::compute(&doc, &[], Viewport::default());
        let layout = LayoutTree::compute(&doc, &styles, Viewport::default());
        let front = doc.get_element_by_id("front").unwrap();
        assert_eq!(layout.hit_test(20.0, 20.0), Some(front));
        let h2 = layout.get(doc.get_element_by_id("h2").unwrap()).unwrap().rect;
        let d2 = layout.get(doc.get_element_by_id("d2").unwrap()).unwrap().rect;
        assert!((h2.x - d2.x).abs() < 0.5 && (h2.width - d2.width).abs() < 0.5);
    }
}
