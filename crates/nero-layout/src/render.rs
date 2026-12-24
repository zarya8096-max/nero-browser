use crate::layout::LayoutTree;
use nero_core::sym;
use nero_dom::{Document, NodeId};
use nero_style::{Color, StyleTree};
use std::collections::HashMap;

/// Renders a crisp, lightweight SVG DOM screenshot with optional `@ref` overlays.
/// Zero GPU/Skia dependencies, ideal for debugging and vision-capable agent verification.
pub fn render_svg(
    doc: &Document,
    styles: &StyleTree,
    layout: &LayoutTree,
    refs: &HashMap<NodeId, String>,
) -> String {
    let w = layout.viewport.width;
    let h = layout.viewport.height;
    let mut svg = String::with_capacity(4096);
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">"
    ));
    svg.push_str(&format!("<rect width=\"{w}\" height=\"{h}\" fill=\"#ffffff\"/>"));

    for &id in &layout.paint_order {
        let Some(lb) = layout.get(id) else { continue };
        if !lb.visible || !lb.in_viewport {
            continue;
        }
        let Some(st) = styles.get(id) else { continue };
        let r = lb.rect;

        if st.background_color.a > 0 {
            svg.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"{}\"/>",
                r.x,
                r.y,
                r.width,
                r.height,
                st.background_color.to_css_string()
            ));
        }

        let tag = doc.node(id).tag;
        let is_control = matches!(tag, sym::INPUT | sym::BUTTON | sym::SELECT | sym::TEXTAREA);
        if is_control || st.border_width.top > 0.0 || st.border_width.left > 0.0 {
            svg.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"none\" stroke=\"#94a3b8\" stroke-width=\"1\" rx=\"3\"/>",
                r.x, r.y, r.width, r.height
            ));
        }

        if tag == sym::IMG {
            svg.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"#f1f5f9\" stroke=\"#cbd5e1\"/>",
                r.x, r.y, r.width, r.height
            ));
            let alt = doc.get_attr(id, sym::ALT).unwrap_or("img");
            if !alt.is_empty() {
                svg.push_str(&format!(
                    "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"11\" fill=\"#64748b\">{}</text>",
                    r.x + 6.0,
                    r.y + 16.0,
                    xml_escape(alt)
                ));
            }
            continue;
        }

        let direct_text = direct_label_text(doc, id);
        if !direct_text.is_empty() {
            let escaped = xml_escape(&direct_text);
            svg.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"{:.0}\" fill=\"{}\">{}</text>",
                r.x + 6.0,
                r.y + st.font_size + 4.0,
                st.font_size.min(28.0),
                st.color.to_css_string(),
                escaped
            ));
        }

        if let Some(ref_id) = refs.get(&id) {
            svg.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"14\" rx=\"2\" fill=\"#2563eb\" opacity=\"0.9\"/>",
                r.x,
                (r.y - 2.0).max(0.0),
                (ref_id.len() as f32 * 7.0 + 6.0)
            ));
            svg.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"10\" fill=\"#ffffff\">{}</text>",
                r.x + 3.0,
                (r.y + 9.0).max(10.0),
                xml_escape(ref_id)
            ));
        }
    }

    svg.push_str("</svg>");
    svg
}

/// Renders a valid RGBA PNG screenshot of the headless layout using a pure-Rust rasterizer.
pub fn render_png(
    doc: &Document,
    styles: &StyleTree,
    layout: &LayoutTree,
    refs: &HashMap<NodeId, String>,
) -> Vec<u8> {
    render_png_with_options(doc, styles, layout, refs, 0.0, false)
}

/// Renders a PNG screenshot supporting vertical scroll offset and `full_page` capture.
pub fn render_png_with_options(
    doc: &Document,
    styles: &StyleTree,
    layout: &LayoutTree,
    refs: &HashMap<NodeId, String>,
    scroll_y: f32,
    full_page: bool,
) -> Vec<u8> {
    let w = layout.viewport.width.clamp(64, 1920) as usize;
    let target_h = if full_page {
        (layout.document_height.ceil() as u32).clamp(64, 8192)
    } else {
        layout.viewport.height.clamp(64, 1440)
    };
    let h = target_h as usize;
    let mut fb = vec![255u8; w * h * 4];
    let y_off = if full_page { 0.0 } else { scroll_y.max(0.0) };

    for &id in &layout.paint_order {
        let Some(lb) = layout.get(id) else { continue };
        if !lb.visible {
            continue;
        }
        let Some(st) = styles.get(id) else { continue };
        let ry = lb.rect.y - y_off;
        if ry + lb.rect.height < 0.0 || ry > h as f32 {
            continue;
        }
        let x0 = (lb.rect.x.max(0.0) as usize).min(w);
        let y0 = (ry.max(0.0) as usize).min(h);
        let x1 = ((lb.rect.x + lb.rect.width).max(0.0) as usize).min(w);
        let y1 = ((ry + lb.rect.height).max(0.0) as usize).min(h);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }

        if st.background_color.a > 0 {
            blend_rect(&mut fb, w, h, x0, y0, x1, y1, st.background_color);
        }

        let tag = doc.node(id).tag;
        if tag == sym::IMG {
            blend_rect(
                &mut fb,
                w,
                h,
                x0,
                y0,
                x1,
                y1,
                Color { r: 241, g: 245, b: 249, a: 255 },
            );
            stroke_rect(
                &mut fb,
                w,
                h,
                x0,
                y0,
                x1,
                y1,
                Color { r: 148, g: 163, b: 184, a: 255 },
            );
            let alt = doc.get_attr(id, sym::ALT).unwrap_or("[img]");
            if !alt.is_empty() && x0 + 6 < w && y0 + 8 < h {
                draw_ascii_text(
                    &mut fb,
                    w,
                    h,
                    x0 + 4,
                    y0 + 6,
                    alt,
                    Color { r: 71, g: 85, b: 105, a: 255 },
                    x1,
                );
            }
            continue;
        }

        if matches!(tag, sym::INPUT | sym::BUTTON | sym::SELECT | sym::TEXTAREA | sym::A) {
            let border_col = if tag == sym::A {
                Color::LINK_BLUE
            } else {
                Color { r: 100, g: 116, b: 139, a: 255 }
            };
            stroke_rect(&mut fb, w, h, x0, y0, x1, y1, border_col);
        } else if st.border_width.top > 0.0
            || st.border_width.right > 0.0
            || st.border_width.bottom > 0.0
            || st.border_width.left > 0.0
        {
            stroke_rect(
                &mut fb,
                w,
                h,
                x0,
                y0,
                x1,
                y1,
                Color { r: 203, g: 213, b: 225, a: 255 },
            );
        }

        let label = direct_label_text(doc, id);
        if !label.is_empty() && x0 + 6 < w && y0 + 8 < h {
            draw_ascii_text(&mut fb, w, h, x0 + 4, y0 + 6, &label, st.color, x1);
        }

        if let Some(ref_id) = refs.get(&id) {
            let bw = (ref_id.len() * 6 + 4).min(w.saturating_sub(x0));
            let bh = 11.min(h.saturating_sub(y0));
            blend_rect(
                &mut fb,
                w,
                h,
                x0,
                y0,
                x0 + bw,
                y0 + bh,
                Color { r: 37, g: 99, b: 235, a: 230 },
            );
            draw_ascii_text(&mut fb, w, h, x0 + 2, y0 + 2, ref_id, Color::WHITE, x0 + bw);
        }
    }

    encode_png(w as u32, h as u32, &fb)
}

/// Pure-Rust valid PDF 1.4 generator for CDP `Page.printToPDF` (zero Chromium/Skia dependency).
pub fn render_pdf(doc: &Document, title: &str, url: &str) -> Vec<u8> {
    let mut lines: Vec<(bool, String)> = Vec::new();
    let heading = if title.is_empty() { url } else { title };
    lines.push((true, pdf_sanitize(heading)));
    lines.push((false, pdf_sanitize(url)));
    lines.push((false, String::new()));

    let root = doc.body().unwrap_or_else(|| doc.root());
    for id in doc.descendants(root) {
        let n = doc.node(id);
        if n.kind != nero_dom::NodeKind::Element {
            continue;
        }
        let is_heading = matches!(n.tag, sym::H1 | sym::H2 | sym::H3);
        let is_block = is_heading || matches!(n.tag, sym::P | sym::LI | sym::BLOCKQUOTE | sym::PRE);
        if is_block {
            let raw = doc.inner_text(id);
            for wrapped in wrap_text(&pdf_sanitize(&raw), if is_heading { 64 } else { 88 }) {
                lines.push((is_heading, wrapped));
            }
            lines.push((false, String::new()));
        }
        if lines.len() > 2500 {
            break;
        }
    }

    // Paginate ~48 lines per US Letter page (612 x 792 pt)
    let per_page = 48usize;
    let chunks: Vec<&[(bool, String)]> = if lines.is_empty() {
        vec![&[]]
    } else {
        lines.chunks(per_page).collect()
    };

    let mut objects: Vec<Vec<u8>> = vec![
        Vec::new(), // 1: Catalog placeholder
        Vec::new(), // 2: Pages placeholder
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_vec(),
    ];

    let mut page_ids = Vec::new();
    for chunk in chunks {
        let mut content = String::from("BT\n");
        let mut y = 748i32;
        for (bold, text) in chunk {
            if !text.is_empty() {
                let (font, size) = if *bold { ("/F2", 14) } else { ("/F1", 10) };
                content.push_str(&format!(
                    "{font} {size} Tf 48 {y} Td ({}) Tj -48 -{y} Td\n",
                    pdf_escape(text)
                ));
            }
            y -= if *bold { 19 } else { 14 };
        }
        content.push_str("ET\n");
        let stream_bytes = content.into_bytes();
        let content_id = objects.len() + 1;
        let mut cobj = format!("<< /Length {} >>\nstream\n", stream_bytes.len()).into_bytes();
        cobj.extend_from_slice(&stream_bytes);
        cobj.extend_from_slice(b"endstream");
        objects.push(cobj);

        let page_id = objects.len() + 1;
        page_ids.push(page_id);
        let pobj = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_id} 0 R >>"
        );
        objects.push(pobj.into_bytes());
    }

    let kids = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    objects[1] = format!(
        "<< /Type /Pages /Kids [{kids}] /Count {} >>",
        page_ids.len()
    )
    .into_bytes();

    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0usize];
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn pdf_sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii() && !ch.is_ascii_control() {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push(' ');
        } else {
            out.push('?');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn pdf_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

fn wrap_text(s: &str, max_cols: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if !cur.is_empty() && cur.len() + 1 + word.len() > max_cols {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn direct_label_text(doc: &Document, id: NodeId) -> String {
    let tag = doc.node(id).tag;
    if tag == sym::INPUT {
        let val = doc.form_value(id);
        if !val.is_empty() {
            return val;
        }
        return doc.get_attr(id, sym::PLACEHOLDER).unwrap_or("").to_string();
    }
    let mut s = String::new();
    for c in doc.children(id) {
        if doc.node(c).is_text() {
            let t = doc.node_text(c).trim();
            if !t.is_empty() {
                if !s.is_empty() {
                    s.push(' ');
                }
                s.push_str(t);
            }
        }
    }
    if s.chars().count() > 96 {
        s = s.chars().take(96).collect();
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn blend_rect(fb: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize, c: Color) {
    let a = c.a as f32 / 255.0;
    let inv = 1.0 - a;
    for y in y0..y1.min(h) {
        let row = y * w * 4;
        for x in x0..x1.min(w) {
            let idx = row + x * 4;
            if c.a == 255 {
                fb[idx] = c.r;
                fb[idx + 1] = c.g;
                fb[idx + 2] = c.b;
            } else {
                fb[idx] = (c.r as f32 * a + fb[idx] as f32 * inv) as u8;
                fb[idx + 1] = (c.g as f32 * a + fb[idx + 1] as f32 * inv) as u8;
                fb[idx + 2] = (c.b as f32 * a + fb[idx + 2] as f32 * inv) as u8;
            }
            fb[idx + 3] = 255;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rect(fb: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize, c: Color) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for x in x0..x1.min(w) {
        put_px(fb, w, h, x, y0, c);
        put_px(fb, w, h, x, y1 - 1, c);
    }
    for y in y0..y1.min(h) {
        put_px(fb, w, h, x0, y, c);
        put_px(fb, w, h, x1 - 1, y, c);
    }
}

#[inline]
fn put_px(fb: &mut [u8], w: usize, h: usize, x: usize, y: usize, c: Color) {
    if x < w && y < h {
        let idx = (y * w + x) * 4;
        fb[idx] = c.r;
        fb[idx + 1] = c.g;
        fb[idx + 2] = c.b;
        fb[idx + 3] = 255;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_ascii_text(fb: &mut [u8], w: usize, h: usize, mut x: usize, y: usize, text: &str, c: Color, max_x: usize) {
    for ch in text.chars() {
        if x + 5 >= max_x.min(w) {
            break;
        }
        let glyph = glyph_5x7(ch);
        for (row_idx, &bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if (bits >> (4 - col)) & 1 == 1 {
                    put_px(fb, w, h, x + col, y + row_idx, c);
                }
            }
        }
        x += 6;
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'a' => [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E],
        'c' => [0x00, 0x00, 0x0F, 0x10, 0x10, 0x10, 0x0F],
        'd' => [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F],
        'e' => [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0F],
        'f' => [0x06, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x08],
        'g' => [0x00, 0x0F, 0x11, 0x0F, 0x01, 0x11, 0x0E],
        'h' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'i' => [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => [0x00, 0x00, 0x1A, 0x15, 0x15, 0x11, 0x11],
        'n' => [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'o' => [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => [0x00, 0x1E, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'q' => [0x00, 0x0F, 0x11, 0x0F, 0x01, 0x01, 0x01],
        'r' => [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E],
        't' => [0x08, 0x08, 0x1E, 0x08, 0x08, 0x09, 0x06],
        'u' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => [0x00, 0x11, 0x11, 0x0F, 0x01, 0x11, 0x0E],
        'z' => [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0E],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x11, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x06],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x06, 0x02, 0x04],
        ':' => [0x00, 0x06, 0x06, 0x00, 0x06, 0x06, 0x00],
        ';' => [0x00, 0x06, 0x06, 0x00, 0x06, 0x02, 0x04],
        '/' => [0x01, 0x02, 0x04, 0x04, 0x08, 0x10, 0x00],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '*' => [0x00, 0x11, 0x0A, 0x1F, 0x0A, 0x11, 0x00],
        '#' => [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00],
        '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
        '%' => [0x19, 0x1A, 0x02, 0x04, 0x08, 0x0B, 0x13],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        '"' => [0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        ' ' => [0x00; 7],
        _ => [0x00, 0x0E, 0x0A, 0x0A, 0x0E, 0x00, 0x00],
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Pure-Rust PNG encoder (RGBA8, RFC 1950 stored-DEFLATE stream, valid CRC32 + Adler32).
fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_bytes = width as usize * 4;
    let raw_len = height as usize * (1 + row_bytes);
    let mut raw = Vec::with_capacity(raw_len);
    for y in 0..height as usize {
        raw.push(0u8);
        let s = y * row_bytes;
        raw.extend_from_slice(&rgba[s..s + row_bytes]);
    }

    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);

    let mut pos = 0usize;
    while pos < raw.len() {
        let chunk_len = (raw.len() - pos).min(65535);
        let is_final = pos + chunk_len >= raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let len16 = chunk_len as u16;
        let nlen16 = !len16;
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&nlen16.to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len;
    }
    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8);
    ihdr.push(6);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_buf = Vec::with_capacity(4 + data.len());
    crc_buf.extend_from_slice(kind);
    crc_buf.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}
