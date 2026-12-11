use nero_core::{sym, Viewport};
use nero_dom::{Document, NodeId, NodeKind};
use nero_style::{ComputedStyle, Display, Position, StyleTree, Visibility};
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

/// Headless Box Layout Engine: computes Chromium-equivalent `getBoundingClientRect()`,
/// CDP `DOM.getBoxModel`, visibility, viewport intersection, and hit-testing without GPU textures.
#[derive(Debug, Clone, Default)]
pub struct LayoutTree {
    pub boxes: HashMap<NodeId, LayoutBox>,
    pub paint_order: Vec<NodeId>,
    pub document_height: f32,
    pub viewport: Viewport,
}

impl LayoutTree {
    pub fn compute(doc: &Document, styles: &StyleTree, viewport: Viewport) -> Self {
        let mut tree = Self {
            boxes: HashMap::with_capacity(doc.node_count() / 2),
            paint_order: Vec::with_capacity(doc.node_count() / 2),
            document_height: viewport.height as f32,
            viewport,
        };

        if let Some(root) = doc.body().or_else(|| doc.document_element()) {
            let avail_w = viewport.width as f32;
            let height = tree.layout_node(doc, styles, root, 0.0, 0.0, avail_w, 0);
            tree.document_height = height.max(viewport.height as f32);
        }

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

        let pos_x = match st.position {
            Position::Absolute | Position::Fixed => st.left.unwrap_or(x),
            _ => x + st.margin.left,
        };
        let pos_y = match st.position {
            Position::Absolute | Position::Fixed => st.top.unwrap_or(y),
            _ => y + st.margin.top,
        };

        let pad_x = st.padding.left + st.padding.right + st.border_width.left + st.border_width.right;
        let pad_y = st.padding.top + st.padding.bottom + st.border_width.top + st.border_width.bottom;

        // Intrinsic dimensions for replaced / form elements
        let (intrinsic_w, intrinsic_h) = intrinsic_size(doc, id, st);

        let outer_w = st.width.unwrap_or_else(|| {
            if let Some(iw) = intrinsic_w {
                iw
            } else if matches!(st.display, Display::Inline | Display::InlineBlock) {
                let text = doc.inner_text(id);
                ((text.chars().count() as f32 * st.font_size * 0.56) + pad_x)
                    .clamp(24.0, avail_w.max(24.0))
            } else {
                (avail_w - st.margin.left - st.margin.right).max(0.0)
            }
        });

        let inner_x = pos_x + st.border_width.left + st.padding.left;
        let inner_y = pos_y + st.border_width.top + st.padding.top;
        let inner_w = (outer_w - pad_x).max(0.0);

        let mut cursor_x = inner_x;
        let mut cursor_y = inner_y;
        let mut row_h = 0.0f32;
        let is_flex_row = st.display == Display::Flex && st.flex_row;

        // Reserve space in paint order before children so parent paints behind children
        self.paint_order.push(id);

        let elem_children: Vec<NodeId> = doc.children(id).collect();
        let flex_child_count = if is_flex_row {
            elem_children
                .iter()
                .filter(|&&c| {
                    doc.node(c).kind == NodeKind::Element
                        && styles
                            .get(c)
                            .map(|s| s.display != Display::None)
                            .unwrap_or(false)
                })
                .count()
                .max(1)
        } else {
            1
        };

        for child in elem_children {
            let cn = doc.node(child);
            match cn.kind {
                NodeKind::Text => {
                    let t = doc.node_text(child).trim();
                    if !t.is_empty() {
                        let char_w = (st.font_size * 0.56).max(4.0);
                        let chars_per_line = (inner_w / char_w).max(1.0);
                        let lines = (t.chars().count() as f32 / chars_per_line).ceil().max(1.0);
                        let h = lines * st.line_height;
                        cursor_y += h;
                    }
                }
                NodeKind::Element => {
                    let Some(cst) = styles.get(child) else {
                        continue;
                    };
                    if cst.display == Display::None {
                        continue;
                    }
                    if is_flex_row {
                        let slot_w = inner_w / flex_child_count as f32;
                        let ch = self.layout_node(doc, styles, child, cursor_x, cursor_y, slot_w, depth + 1);
                        cursor_x += slot_w;
                        row_h = row_h.max(ch);
                    } else if matches!(cst.display, Display::Inline | Display::InlineBlock) {
                        let est_w = cst.width.unwrap_or_else(|| {
                            intrinsic_size(doc, child, cst)
                                .0
                                .unwrap_or_else(|| {
                                    (doc.inner_text(child).chars().count() as f32 * cst.font_size * 0.56 + 16.0)
                                        .min(inner_w)
                                })
                        });
                        if cursor_x + est_w > inner_x + inner_w && cursor_x > inner_x {
                            cursor_x = inner_x;
                            cursor_y += row_h.max(st.line_height);
                            row_h = 0.0;
                        }
                        let ch = self.layout_node(doc, styles, child, cursor_x, cursor_y, inner_w, depth + 1);
                        let actual_w = self.boxes.get(&child).map(|b| b.rect.width).unwrap_or(est_w);
                        cursor_x += actual_w + 6.0;
                        row_h = row_h.max(ch);
                    } else {
                        if row_h > 0.0 {
                            cursor_y += row_h;
                            cursor_x = inner_x;
                            row_h = 0.0;
                        }
                        let ch = self.layout_node(doc, styles, child, inner_x, cursor_y, inner_w, depth + 1);
                        if !matches!(cst.position, Position::Absolute | Position::Fixed) {
                            cursor_y += ch;
                        }
                    }
                }
                _ => {}
            }
        }

        if row_h > 0.0 {
            cursor_y += row_h;
        }

        let content_h = (cursor_y - inner_y).max(intrinsic_h.unwrap_or(0.0));
        let outer_h = st.height.unwrap_or(content_h + pad_y).max(intrinsic_h.unwrap_or(0.0));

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
            x: inner_x,
            y: inner_y,
            width: inner_w,
            height: (outer_h - pad_y).max(0.0),
        };
        let margin = BoxRect {
            x: pos_x - st.margin.left,
            y: pos_y - st.margin.top,
            width: outer_w + st.margin.left + st.margin.right,
            height: outer_h + st.margin.top + st.margin.bottom,
        };

        let visible = st.visibility == Visibility::Visible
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

    pub fn get(&self, id: NodeId) -> Option<&LayoutBox> {
        self.boxes.get(&id)
    }

    /// Hit-tests `(x, y)` in reverse paint order (topmost visible element first).
    pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        let mut best: Option<(i32, usize, NodeId)> = None;
        for (order, &id) in self.paint_order.iter().enumerate() {
            if let Some(b) = self.boxes.get(&id) {
                if b.visible && b.rect.contains(x, y) {
                    let cand = (b.z_index, order, id);
                    if best.map(|prev| (cand.0, cand.1) >= (prev.0, prev.1)).unwrap_or(true) {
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
            let text = doc.inner_text(id);
            (Some((text.chars().count() as f32 * st.font_size * 0.56 + 24.0).max(64.0)), Some(34.0))
        }
        sym::IMG => {
            let w = doc.get_attr(id, sym::WIDTH).and_then(|s| s.parse::<f32>().ok()).unwrap_or(120.0);
            let h = doc.get_attr(id, sym::HEIGHT).and_then(|s| s.parse::<f32>().ok()).unwrap_or(80.0);
            (Some(w), Some(h))
        }
        sym::HR => (None, Some(2.0)),
        sym::BR => (Some(0.0), Some(st.line_height)),
        _ => (None, None),
    }
}
