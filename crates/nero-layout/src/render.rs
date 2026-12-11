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
        if is_control || st.border_width.top > 0.0 {
            svg.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"none\" stroke=\"#94a3b8\" stroke-width=\"1\" rx=\"3\"/>",
                r.x, r.y, r.width, r.height
            ));
        }

        // Direct text label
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

        // Agent `@ref` badge overlay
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
/// Used directly by CDP `Page.captureScreenshot` with zero Skia/Cairo/GPU memory overhead.
pub fn render_png(
    doc: &Document,
    styles: &StyleTree,
    layout: &LayoutTree,
    refs: &HashMap<NodeId, String>,
) -> Vec<u8> {
    let w = layout.viewport.width.clamp(64, 1920) as usize;
    let h = layout.viewport.height.clamp(64, 1440) as usize;
    let mut fb = vec![255u8; w * h * 4];

    for &id in &layout.paint_order {
        let Some(lb) = layout.get(id) else { continue };
        if !lb.visible || !lb.in_viewport {
            continue;
        }
        let Some(st) = styles.get(id) else { continue };
        let x0 = (lb.rect.x.max(0.0) as usize).min(w);
        let y0 = (lb.rect.y.max(0.0) as usize).min(h);
        let x1 = ((lb.rect.x + lb.rect.width).max(0.0) as usize).min(w);
        let y1 = ((lb.rect.y + lb.rect.height).max(0.0) as usize).min(h);

        if st.background_color.a > 0 {
            fill_rect(&mut fb, w, h, x0, y0, x1, y1, st.background_color);
        }

        let tag = doc.node(id).tag;
        if matches!(tag, sym::INPUT | sym::BUTTON | sym::SELECT | sym::TEXTAREA | sym::A) {
            let border_col = if tag == sym::A {
                Color::LINK_BLUE
            } else {
                Color { r: 100, g: 116, b: 139, a: 255 }
            };
            stroke_rect(&mut fb, w, h, x0, y0, x1, y1, border_col);
        }

        let label = direct_label_text(doc, id);
        if !label.is_empty() && x0 + 6 < w && y0 + 8 < h {
            draw_ascii_text(&mut fb, w, h, x0 + 4, y0 + 6, &label, st.color, x1);
        }

        if let Some(ref_id) = refs.get(&id) {
            let bw = (ref_id.len() * 6 + 4).min(w.saturating_sub(x0));
            let bh = 11.min(h.saturating_sub(y0));
            fill_rect(
                &mut fb,
                w,
                h,
                x0,
                y0,
                x0 + bw,
                y0 + bh,
                Color { r: 37, g: 99, b: 235, a: 255 },
            );
            draw_ascii_text(&mut fb, w, h, x0 + 2, y0 + 2, ref_id, Color::WHITE, x0 + bw);
        }
    }

    encode_png(w as u32, h as u32, &fb)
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
fn fill_rect(fb: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize, c: Color) {
    for y in y0..y1.min(h) {
        let row = y * w * 4;
        for x in x0..x1.min(w) {
            let idx = row + x * 4;
            fb[idx] = c.r;
            fb[idx + 1] = c.g;
            fb[idx + 2] = c.b;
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
    match ch.to_ascii_uppercase() {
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
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x06],
        ':' => [0x00, 0x06, 0x06, 0x00, 0x06, 0x06, 0x00],
        '/' => [0x01, 0x02, 0x04, 0x04, 0x08, 0x10, 0x00],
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
        raw.push(0u8); // filter type 0 (None)
        let s = y * row_bytes;
        raw.extend_from_slice(&rgba[s..s + row_bytes]);
    }

    // Wrap raw scanlines in valid zlib stream using uncompressed DEFLATE blocks (max 65535 bytes each)
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78); // CMF: DEFLATE, 32K window
    zlib.push(0x01); // FLG: no dict, check bits valid (0x7801 % 31 == 0)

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
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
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
