use crate::layout::LayoutTree;
use nero_core::sym;
use nero_dom::{Document, NodeId};
use nero_style::{Color, StyleTree, TextAlign};
use std::collections::HashMap;

/// Renders a high-fidelity SVG DOM screenshot with rounded borders, actual colors,
/// typography scaling, `opacity`, `text-align`, and optional `@ref` overlays.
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

    let mut defs = String::new();
    let mut body = String::with_capacity(4096);

    for &id in &layout.paint_order {
        let Some(lb) = layout.get(id) else { continue };
        if !lb.visible || !lb.in_viewport {
            continue;
        }
        let Some(st) = styles.get(id) else { continue };
        let r = lb.rect;
        let rx = st.border_radius.min(r.width * 0.5).min(r.height * 0.5);
        let op_attr = if st.opacity < 0.999 {
            format!(" opacity=\"{:.2}\"", st.opacity)
        } else {
            String::new()
        };
        let clip_attr = if st.overflow_hidden && r.width > 0.0 && r.height > 0.0 {
            defs.push_str(&format!(
                "<clipPath id=\"clip-{}\"><rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"{:.1}\"/></clipPath>",
                id.0, r.x, r.y, r.width, r.height, rx
            ));
            format!(" clip-path=\"url(#clip-{})\"", id.0)
        } else {
            String::new()
        };

        if st.box_shadow {
            body.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"{:.1}\" fill=\"rgba(15,23,42,0.08)\"/>",
                r.x + 2.0, r.y + 4.0, r.width, r.height, rx
            ));
            body.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"{:.1}\" fill=\"rgba(15,23,42,0.06)\"/>",
                r.x + 1.0, r.y + 2.0, r.width, r.height, rx
            ));
        }
        if st.background_color.a > 0 {
            body.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"{:.1}\" fill=\"{}\"{op_attr}/>",
                r.x, r.y, r.width, r.height, rx, st.background_color.to_css_string()
            ));
        }

        let tag = doc.node(id).tag;
        if tag == sym::HR {
            body.push_str(&format!(
                "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{}\" stroke-width=\"1\"/>",
                r.x, r.y, r.x + r.width, r.y, st.border_color.to_css_string()
            ));
            continue;
        }
        let is_control = matches!(tag, sym::INPUT | sym::BUTTON | sym::SELECT | sym::TEXTAREA);
        if is_control
            || st.border_width.top > 0.0
            || st.border_width.left > 0.0
            || st.border_width.right > 0.0
            || st.border_width.bottom > 0.0
        {
            let sw = st
                .border_width
                .top
                .max(st.border_width.left)
                .max(if is_control { 1.0 } else { 0.0 });
            if sw > 0.0 {
                body.push_str(&format!(
                    "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{:.1}\" rx=\"{:.1}\"{op_attr}/>",
                    r.x, r.y, r.width, r.height, st.border_color.to_css_string(), sw, rx
                ));
            }
        }

        if tag == sym::IFRAME {
            body.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"#f8fafc\" stroke=\"#94a3b8\" stroke-dasharray=\"4 2\" rx=\"{:.1}\"/>",
                r.x, r.y, r.width, r.height, rx
            ));
            let label = doc.get_attr(id, sym::TITLE).or_else(|| doc.get_attr(id, sym::SRC)).unwrap_or("iframe");
            body.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"10\" fill=\"#475569\" clip-path=\"none\">[iframe] {}</text>",
                r.x + 6.0, r.y + 15.0, xml_escape(&label.chars().take(48).collect::<String>())
            ));
            continue;
        }

        if tag == sym::IMG {
            body.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"#f1f5f9\" stroke=\"#cbd5e1\" rx=\"{:.1}\"/>",
                r.x, r.y, r.width, r.height, rx
            ));
            body.push_str(&format!(
                "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#cbd5e1\" stroke-width=\"1\"/>",
                r.x, r.y, r.x + r.width, r.y + r.height
            ));
            body.push_str(&format!(
                "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#cbd5e1\" stroke-width=\"1\"/>",
                r.x + r.width, r.y, r.x, r.y + r.height
            ));
            let alt = doc.get_attr(id, sym::ALT).unwrap_or("img");
            if !alt.is_empty() {
                body.push_str(&format!(
                    "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"11\" fill=\"#475569\">{}</text>",
                    r.x + r.width * 0.5,
                    r.y + (r.height * 0.5).max(14.0),
                    xml_escape(alt)
                ));
            }
            continue;
        }

        let direct_text = direct_label_text(doc, id);
        if !direct_text.is_empty() {
            let escaped = xml_escape(&direct_text);
            let is_rtl = contains_rtl(&direct_text);
            let (tx, anchor) = match st.text_align {
                TextAlign::Center => (r.x + r.width * 0.5, "middle"),
                TextAlign::Right => (r.x + r.width - 6.0, "end"),
                _ if is_rtl => (r.x + r.width - 6.0, "end"),
                _ => (r.x + 6.0, "start"),
            };
            let dir_attr = if is_rtl { " direction=\"rtl\" unicode-bidi=\"isolate\"" } else { "" };
            let weight = if st.font_weight >= 600 { " font-weight=\"bold\"" } else { "" };
            let deco = if st.text_decoration_underline { " text-decoration=\"underline\"" } else { "" };
            body.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"{anchor}\"{dir_attr} font-family=\"{}\" font-size=\"{:.0}\"{weight}{deco} fill=\"{}\"{op_attr}{clip_attr}>{escaped}</text>",
                tx,
                r.y + st.font_size + 4.0,
                xml_escape(&st.font_family),
                st.font_size.min(48.0),
                st.color.to_css_string()
            ));
        }

        if let Some(ref_id) = refs.get(&id) {
            body.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"14\" rx=\"2\" fill=\"#2563eb\" opacity=\"0.9\"/>",
                r.x,
                (r.y - 2.0).max(0.0),
                (ref_id.len() as f32 * 7.0 + 6.0)
            ));
            body.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"monospace\" font-size=\"10\" fill=\"#ffffff\">{}</text>",
                r.x + 3.0,
                (r.y + 9.0).max(10.0),
                xml_escape(ref_id)
            ));
        }
    }

    for &(owner, is_after, ref text, rect) in &layout.pseudo_boxes {
        let pst = if is_after { styles.after(owner) } else { styles.before(owner) };
        let (color, fsize) = pst
            .map(|s| (s.color.to_css_string(), s.font_size.min(48.0)))
            .unwrap_or_else(|| ("rgb(17, 24, 39)".into(), 14.0));
        let dir_attr = if contains_rtl(text) { " direction=\"rtl\" unicode-bidi=\"isolate\"" } else { "" };
        body.push_str(&format!(
            "<text x=\"{:.1}\" y=\"{:.1}\"{dir_attr} font-family=\"sans-serif\" font-size=\"{:.0}\" fill=\"{color}\">{}</text>",
            rect.x, rect.y + fsize, fsize, xml_escape(text)
        ));
    }

    if !defs.is_empty() {
        svg.push_str("<defs>");
        svg.push_str(&defs);
        svg.push_str("</defs>");
    }
    svg.push_str(&body);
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

/// Renders a PNG screenshot supporting `scroll_y`, `full_page`, rounded corners, `opacity`,
/// per-side `border-color`/`border-width`, `box-shadow`, `overflow` clip, and wrapped text.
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
        let radius = st.border_radius.min(lb.rect.width * 0.5).min(lb.rect.height * 0.5);
        let op = st.opacity.clamp(0.0, 1.0);
        let with_op = |c: Color| Color {
            r: c.r,
            g: c.g,
            b: c.b,
            a: ((c.a as f32) * op).round().clamp(0.0, 255.0) as u8,
        };

        if st.box_shadow {
            blend_rounded_rect(
                &mut fb,
                w,
                h,
                x0.saturating_add(2),
                y0.saturating_add(4),
                x1.saturating_add(3).min(w),
                y1.saturating_add(5).min(h),
                radius,
                with_op(Color { r: 15, g: 23, b: 42, a: 20 }),
            );
            blend_rounded_rect(
                &mut fb,
                w,
                h,
                x0.saturating_add(1),
                y0.saturating_add(2),
                x1.saturating_add(1).min(w),
                y1.saturating_add(2).min(h),
                radius,
                with_op(Color { r: 15, g: 23, b: 42, a: 18 }),
            );
        }

        if st.background_color.a > 0 {
            blend_rounded_rect(&mut fb, w, h, x0, y0, x1, y1, radius, with_op(st.background_color));
        }

        let tag = doc.node(id).tag;
        if tag == sym::HR {
            blend_rect(&mut fb, w, h, x0, y0, x1, (y0 + 1).min(h), with_op(st.border_color));
            continue;
        }
        if tag == sym::IFRAME {
            blend_rounded_rect(
                &mut fb, w, h, x0, y0, x1, y1, radius,
                with_op(Color { r: 248, g: 250, b: 252, a: 255 }),
            );
            stroke_rect(&mut fb, w, h, x0, y0, x1, y1, with_op(Color { r: 100, g: 116, b: 139, a: 255 }));
            let lbl = doc.get_attr(id, sym::TITLE).or_else(|| doc.get_attr(id, sym::SRC)).unwrap_or("iframe");
            if x0 + 6 < w && y0 + 8 < h {
                draw_ascii_text(
                    &mut fb, w, h, x0 + 4, y0 + 4, &format!("[iframe] {lbl}"),
                    with_op(Color { r: 71, g: 85, b: 105, a: 255 }), x1,
                );
            }
            continue;
        }
        if tag == sym::IMG {
            blend_rounded_rect(
                &mut fb, w, h, x0, y0, x1, y1, radius,
                with_op(Color { r: 241, g: 245, b: 249, a: 255 }),
            );
            let lc = with_op(Color { r: 203, g: 213, b: 225, a: 255 });
            draw_line(&mut fb, w, h, x0, y0, x1.saturating_sub(1), y1.saturating_sub(1), lc);
            draw_line(&mut fb, w, h, x1.saturating_sub(1), y0, x0, y1.saturating_sub(1), lc);
            stroke_rect(&mut fb, w, h, x0, y0, x1, y1, with_op(Color { r: 148, g: 163, b: 184, a: 255 }));
            let alt = doc.get_attr(id, sym::ALT).unwrap_or("[img]");
            if !alt.is_empty() && x0 + 6 < w && y0 + 8 < h {
                draw_ascii_text(
                    &mut fb, w, h, x0 + 4, y0 + 6, alt,
                    with_op(Color { r: 71, g: 85, b: 105, a: 255 }), x1,
                );
            }
            continue;
        }

        let is_ctrl = matches!(tag, sym::INPUT | sym::BUTTON | sym::SELECT | sym::TEXTAREA);
        if is_ctrl {
            stroke_rect(&mut fb, w, h, x0, y0, x1, y1, with_op(st.border_color));
        } else if st.border_width.top > 0.0
            || st.border_width.right > 0.0
            || st.border_width.bottom > 0.0
            || st.border_width.left > 0.0
        {
            let bc = with_op(st.border_color);
            if st.border_width.top > 0.0 {
                blend_rect(&mut fb, w, h, x0, y0, x1, (y0 + st.border_width.top as usize).max(y0 + 1).min(h), bc);
            }
            if st.border_width.bottom > 0.0 {
                let bh = (st.border_width.bottom as usize).max(1);
                blend_rect(&mut fb, w, h, x0, y1.saturating_sub(bh), x1, y1, bc);
            }
            if st.border_width.left > 0.0 {
                blend_rect(&mut fb, w, h, x0, y0, (x0 + st.border_width.left as usize).max(x0 + 1).min(w), y1, bc);
            }
            if st.border_width.right > 0.0 {
                let bw = (st.border_width.right as usize).max(1);
                blend_rect(&mut fb, w, h, x1.saturating_sub(bw), y0, x1, y1, bc);
            }
        }

        let label = direct_label_text(doc, id);
        if !label.is_empty() && x0 + 6 < w && y0 + 8 < h {
            let avail_px = x1.saturating_sub(x0 + 8);
            let max_cols = (avail_px / 6).max(1);
            let mut ty = y0 + 6;
            for line in wrap_text(&label, max_cols).into_iter().take(8) {
                if ty + 7 >= y1.min(h) {
                    break;
                }
                let is_rtl = contains_rtl(&line);
                let lx = match st.text_align {
                    TextAlign::Center => x0 + avail_px.saturating_sub(line.len() * 6) / 2 + 4,
                    TextAlign::Right => x1.saturating_sub(line.len() * 6 + 4).max(x0 + 2),
                    _ if is_rtl => x1.saturating_sub(line.len() * 6 + 4).max(x0 + 2),
                    _ => x0 + 4,
                };
                draw_ascii_text(&mut fb, w, h, lx, ty, &line, with_op(st.color), x1);
                if st.text_decoration_underline {
                    let ul_end = (lx + line.len() * 6).min(x1);
                    blend_rect(&mut fb, w, h, lx, (ty + 8).min(h - 1), ul_end, (ty + 9).min(h), with_op(st.color));
                }
                ty += 10;
            }
        }

        if let Some(ref_id) = refs.get(&id) {
            let bw = (ref_id.len() * 6 + 4).min(w.saturating_sub(x0));
            let bh = 11.min(h.saturating_sub(y0));
            blend_rect(&mut fb, w, h, x0, y0, x0 + bw, y0 + bh, Color { r: 37, g: 99, b: 235, a: 230 });
            draw_ascii_text(&mut fb, w, h, x0 + 2, y0 + 2, ref_id, Color::WHITE, x0 + bw);
        }
    }

    for &(owner, is_after, ref text, rect) in &layout.pseudo_boxes {
        let py = rect.y - y_off;
        if py < 0.0 || py >= h as f32 || rect.x < 0.0 || rect.x >= w as f32 {
            continue;
        }
        let color = if is_after { styles.after(owner) } else { styles.before(owner) }
            .map(|s| s.color)
            .unwrap_or(Color::BLACK);
        let max_x = ((rect.x + rect.width) as usize).min(w);
        draw_ascii_text(&mut fb, w, h, rect.x as usize, py as usize, text, color, max_x);
    }

    encode_png(w as u32, h as u32, &fb)
}

#[derive(Clone, Copy)]
enum PdfLineKind {
    Heading,
    Body,
    Code,
    Rule,
}

/// Pure-Rust valid PDF 1.4 generator for CDP `Page.printToPDF` with headings, monospace code blocks,
/// table rows, horizontal rules, and page numbers (`Page X of Y`).
pub fn render_pdf(doc: &Document, title: &str, url: &str) -> Vec<u8> {
    let mut lines: Vec<(PdfLineKind, String)> = Vec::new();
    let heading = if title.is_empty() { url } else { title };
    lines.push((PdfLineKind::Heading, pdf_sanitize(heading)));
    lines.push((PdfLineKind::Body, pdf_sanitize(url)));
    lines.push((PdfLineKind::Rule, String::new()));

    let root = doc.body().unwrap_or_else(|| doc.root());
    for id in doc.descendants(root) {
        let n = doc.node(id);
        if n.kind != nero_dom::NodeKind::Element {
            continue;
        }
        if n.tag == sym::HR {
            lines.push((PdfLineKind::Rule, String::new()));
        } else if matches!(n.tag, sym::H1 | sym::H2 | sym::H3) {
            let raw = doc.inner_text(id);
            for wrapped in wrap_text(&pdf_sanitize(&raw), 62) {
                lines.push((PdfLineKind::Heading, wrapped));
            }
            lines.push((PdfLineKind::Body, String::new()));
        } else if n.tag == sym::PRE {
            for ln in doc.inner_text(id).lines().take(64) {
                let s = pdf_sanitize(ln);
                for wrapped in wrap_text(&s, 84) {
                    lines.push((PdfLineKind::Code, wrapped));
                }
            }
            lines.push((PdfLineKind::Body, String::new()));
        } else if n.tag == sym::TR {
            let cells: Vec<String> = doc
                .children(id)
                .filter(|&c| matches!(doc.node(c).tag, sym::TD | sym::TH))
                .map(|c| pdf_sanitize(&doc.inner_text(c)))
                .collect();
            if !cells.is_empty() {
                for wrapped in wrap_text(&cells.join(" | "), 88) {
                    lines.push((PdfLineKind::Body, wrapped));
                }
            }
        } else if matches!(n.tag, sym::P | sym::LI | sym::BLOCKQUOTE) {
            let raw = doc.inner_text(id);
            let prefix = if n.tag == sym::LI { "- " } else if n.tag == sym::BLOCKQUOTE { "> " } else { "" };
            for (i, wrapped) in wrap_text(&pdf_sanitize(&raw), 86).into_iter().enumerate() {
                let text = if i == 0 { format!("{prefix}{wrapped}") } else { wrapped };
                lines.push((PdfLineKind::Body, text));
            }
            lines.push((PdfLineKind::Body, String::new()));
        }
        if lines.len() > 3000 {
            break;
        }
    }

    let per_page = 46usize;
    let chunks: Vec<&[(PdfLineKind, String)]> = if lines.is_empty() {
        vec![&[]]
    } else {
        lines.chunks(per_page).collect()
    };
    let total_pages = chunks.len();

    let mut objects: Vec<Vec<u8>> = vec![
        Vec::new(), // 1: Catalog
        Vec::new(), // 2: Pages
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),      // 3: /F1
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_vec(), // 4: /F2
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_vec(),        // 5: /F3
    ];

    let mut page_ids = Vec::new();
    for (pidx, chunk) in chunks.iter().enumerate() {
        let mut content = String::new();
        let mut y = 748i32;
        for (kind, text) in *chunk {
            match kind {
                PdfLineKind::Rule => {
                    content.push_str(&format!("0.75 w 48 {y} m 564 {y} l S\n"));
                    y -= 12;
                }
                PdfLineKind::Heading => {
                    if !text.is_empty() {
                        content.push_str(&format!(
                            "BT /F2 14 Tf 48 {y} Td ({}) Tj ET\n",
                            pdf_escape(text)
                        ));
                    }
                    y -= 19;
                }
                PdfLineKind::Code => {
                    if !text.is_empty() {
                        content.push_str(&format!(
                            "BT /F3 9 Tf 56 {y} Td ({}) Tj ET\n",
                            pdf_escape(text)
                        ));
                    }
                    y -= 12;
                }
                PdfLineKind::Body => {
                    if !text.is_empty() {
                        content.push_str(&format!(
                            "BT /F1 10 Tf 48 {y} Td ({}) Tj ET\n",
                            pdf_escape(text)
                        ));
                    }
                    y -= 14;
                }
            }
        }
        // Page footer
        content.push_str(&format!(
            "BT /F1 8 Tf 48 28 Td (Page {} of {}) Tj ET\n",
            pidx + 1,
            total_pages
        ));

        let stream_bytes = content.into_bytes();
        let content_id = objects.len() + 1;
        let mut cobj = format!("<< /Length {} >>\nstream\n", stream_bytes.len()).into_bytes();
        cobj.extend_from_slice(&stream_bytes);
        cobj.extend_from_slice(b"endstream");
        objects.push(cobj);

        let page_id = objects.len() + 1;
        page_ids.push(page_id);
        let pobj = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R >> >> /Contents {content_id} 0 R >>"
        );
        objects.push(pobj.into_bytes());
    }

    let kids = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    objects[1] = format!("<< /Type /Pages /Kids [{kids}] /Count {total_pages} >>").into_bytes();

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
    if s.chars().count() > 256 {
        s = s.chars().take(256).collect();
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn blend_rounded_rect(
    fb: &mut [u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    radius: f32,
    c: Color,
) {
    if radius <= 0.5 || c.a == 0 {
        blend_rect(fb, w, h, x0, y0, x1, y1, c);
        return;
    }
    let r = radius.min(((x1 - x0) as f32) * 0.5).min(((y1 - y0) as f32) * 0.5);
    let r_sq = r * r;
    let a = c.a as f32 / 255.0;
    let inv = 1.0 - a;
    for y in y0..y1.min(h) {
        let row = y * w * 4;
        for x in x0..x1.min(w) {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let inside = if fx < x0 as f32 + r && fy < y0 as f32 + r {
                (fx - (x0 as f32 + r)).powi(2) + (fy - (y0 as f32 + r)).powi(2) <= r_sq
            } else if fx > x1 as f32 - r && fy < y0 as f32 + r {
                (fx - (x1 as f32 - r)).powi(2) + (fy - (y0 as f32 + r)).powi(2) <= r_sq
            } else if fx < x0 as f32 + r && fy > y1 as f32 - r {
                (fx - (x0 as f32 + r)).powi(2) + (fy - (y1 as f32 - r)).powi(2) <= r_sq
            } else if fx > x1 as f32 - r && fy > y1 as f32 - r {
                (fx - (x1 as f32 - r)).powi(2) + (fy - (y1 as f32 - r)).powi(2) <= r_sq
            } else {
                true
            };
            if !inside {
                continue;
            }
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
fn blend_rect(fb: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize, c: Color) {
    if c.a == 0 {
        return;
    }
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
        if c.a == 255 {
            fb[idx] = c.r;
            fb[idx + 1] = c.g;
            fb[idx + 2] = c.b;
        } else {
            let a = c.a as f32 / 255.0;
            let inv = 1.0 - a;
            fb[idx] = (c.r as f32 * a + fb[idx] as f32 * inv) as u8;
            fb[idx + 1] = (c.g as f32 * a + fb[idx + 1] as f32 * inv) as u8;
            fb[idx + 2] = (c.b as f32 * a + fb[idx + 2] as f32 * inv) as u8;
        }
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

fn contains_rtl(s: &str) -> bool {
    s.chars().any(|ch| {
        matches!(
            ch as u32,
            0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn draw_line(fb: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize, c: Color) {
    let mut x = x0 as isize;
    let mut y = y0 as isize;
    let ex = x1 as isize;
    let ey = y1 as isize;
    let dx = (ex - x).abs();
    let dy = -(ey - y).abs();
    let sx = if x < ex { 1 } else { -1 };
    let sy = if y < ey { 1 } else { -1 };
    let mut err = dx + dy;
    for _ in 0..((w + h) * 2) {
        if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
            let idx = (y as usize * w + x as usize) * 4;
            let a = c.a as f32 / 255.0;
            let inv = 1.0 - a;
            fb[idx] = (fb[idx] as f32 * inv + c.r as f32 * a) as u8;
            fb[idx + 1] = (fb[idx + 1] as f32 * inv + c.g as f32 * a) as u8;
            fb[idx + 2] = (fb[idx + 2] as f32 * inv + c.b as f32 * a) as u8;
        }
        if x == ex && y == ey {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::LayoutTree;
    use nero_core::Viewport;
    use nero_dom::parse_html;
    use nero_style::{StyleEngine, Stylesheet};
    use std::sync::Arc;

    #[test]
    fn svg_and_png_render_pseudo_clip_rtl_img_and_iframe() {
        let css = Arc::new(Stylesheet::parse(
            r#"
            .box { width: 300px; height: 80px; overflow: hidden; box-shadow: 0 2px 4px rgba(0,0,0,.2); }
            .box::before { content: "TAG:"; color: #dc2626; }
            "#,
        ));
        let doc = parse_html(
            r#"<html><body>
              <div class="box" dir="rtl">سلام دنیا</div>
              <img src="/a.png" alt="Logo" width="80" height="40">
              <iframe src="https://sub.test/embed" title="Widget" width="200" height="60"></iframe>
            </body></html>"#,
        );
        let vp = Viewport::default();
        let st = StyleEngine::compute(&doc, &[css], vp);
        let lt = LayoutTree::compute(&doc, &st, vp);
        let refs = HashMap::new();
        let svg = render_svg(&doc, &st, &lt, &refs);
        assert!(svg.contains("<clipPath id="));
        assert!(svg.contains("direction=\"rtl\""));
        assert!(svg.contains("TAG:"));
        assert!(svg.contains("[iframe] Widget"));
        assert!(svg.contains("<line "));

        let png = render_png(&doc, &st, &lt, &refs);
        assert!(png.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));
        assert!(png.len() > 200);
    }
}
