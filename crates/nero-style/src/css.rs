use crate::selector::{parse_selector_list, SelectorList};
use nero_core::Viewport;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Declaration {
    pub property: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MediaBranch {
    pub negated: bool,
    pub print_only: bool,
    pub screen_only: bool,
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub min_height: Option<f32>,
    pub max_height: Option<f32>,
    pub prefers_dark: Option<bool>,
    pub orientation_landscape: Option<bool>,
}

impl MediaBranch {
    fn matches(&self, viewport: Viewport) -> bool {
        let mut ok = true;
        if self.print_only && !viewport.print_media {
            ok = false;
        }
        if self.screen_only && viewport.print_media {
            ok = false;
        }
        let w = viewport.width as f32;
        let h = viewport.height as f32;
        if let Some(min) = self.min_width {
            if w < min {
                ok = false;
            }
        }
        if let Some(max) = self.max_width {
            if w > max {
                ok = false;
            }
        }
        if let Some(min) = self.min_height {
            if h < min {
                ok = false;
            }
        }
        if let Some(max) = self.max_height {
            if h > max {
                ok = false;
            }
        }
        if let Some(want_dark) = self.prefers_dark {
            if viewport.prefers_dark != want_dark {
                ok = false;
            }
        }
        if let Some(want_land) = self.orientation_landscape {
            let is_land = w >= h;
            if is_land != want_land {
                ok = false;
            }
        }
        if self.negated { !ok } else { ok }
    }
}

#[derive(Debug, Clone, Default)]
pub struct MediaCondition {
    pub branches: Vec<MediaBranch>,
}

impl MediaCondition {
    pub fn matches(&self, viewport: Viewport) -> bool {
        if self.branches.is_empty() {
            return true;
        }
        self.branches.iter().any(|b| b.matches(viewport))
    }
}

#[derive(Debug, Clone)]
pub struct StyleRule {
    pub selector_text: String,
    pub selectors: SelectorList,
    pub declarations: Vec<Declaration>,
    pub media: Vec<MediaCondition>,
}

pub type KeyframeStop = (String, Vec<Declaration>);

#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub rules: Vec<StyleRule>,
    pub imports: Vec<String>,
    pub keyframes: HashMap<String, Vec<KeyframeStop>>,
}

impl Stylesheet {
    pub fn parse(css: &str) -> Self {
        let cleaned = strip_comments(css);
        let mut rules = Vec::new();
        let mut imports = Vec::new();
        let mut keyframes = HashMap::new();
        parse_block(&cleaned, &[], &mut rules, &mut imports, &mut keyframes);
        Self {
            rules,
            imports,
            keyframes,
        }
    }
}

pub fn parse_inline_style(style: &str) -> Vec<Declaration> {
    parse_declarations(style)
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        if let Some(q) = quote {
            let ch = css[i..].chars().next().unwrap();
            out.push(ch);
            if ch == '\\' && i + 1 < bytes.len() {
                i += ch.len_utf8();
                let next = css[i..].chars().next().unwrap();
                out.push(next);
                i += next.len_utf8();
                continue;
            }
            if bytes[i] == q {
                quote = None;
            }
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            quote = Some(bytes[i]);
            out.push(bytes[i] as char);
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            let ch = css[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn parse_block(
    input: &str,
    media_stack: &[MediaCondition],
    out: &mut Vec<StyleRule>,
    imports: &mut Vec<String>,
    keyframes: &mut HashMap<String, Vec<KeyframeStop>>,
) {
    if media_stack.len() > 16 {
        return;
    }
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        // At-rules (`@media`, `@supports`, `@layer`, `@keyframes`, `@import`, etc.)
        if bytes[i] == b'@' {
            let start = i;
            let mut quote: Option<u8> = None;
            let mut pdepth = 0i32;
            while i < len {
                let b = bytes[i];
                if let Some(q) = quote {
                    if b == b'\\' {
                        i = (i + 2).min(len);
                        continue;
                    }
                    if b == q {
                        quote = None;
                    }
                    i += 1;
                    continue;
                }
                match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'(' => pdepth += 1,
                    b')' => pdepth = (pdepth - 1).max(0),
                    b'{' | b';' if pdepth == 0 => break,
                    _ => {}
                }
                i += 1;
            }
            let prelude = input[start..i].trim();
            if i < len && bytes[i] == b';' {
                let lower = prelude.to_ascii_lowercase();
                if lower.starts_with("@import") {
                    if let Some(href) = extract_import_url(prelude) {
                        imports.push(href);
                    }
                }
                i += 1;
                continue;
            }
            if i < len && bytes[i] == b'{' {
                let (inner, after) = extract_braces(input, i);
                i = after;
                let lower = prelude.to_ascii_lowercase();
                if lower.starts_with("@media") {
                    let cond_str = prelude.get(6..).unwrap_or("");
                    let mut next_stack = media_stack.to_vec();
                    next_stack.push(parse_media_condition(cond_str));
                    parse_block(inner, &next_stack, out, imports, keyframes);
                } else if lower.starts_with("@keyframes") || lower.starts_with("@-webkit-keyframes") {
                    if let Some(name) = prelude.split_ascii_whitespace().nth(1) {
                        let stops = parse_keyframes(inner);
                        if !stops.is_empty() {
                            keyframes.insert(name.to_string(), stops);
                        }
                    }
                } else if lower.starts_with("@supports")
                    || lower.starts_with("@layer")
                    || lower.starts_with("@scope")
                {
                    // Unwrap modern CSS cascade/feature blocks
                    parse_block(inner, media_stack, out, imports, keyframes);
                }
                continue;
            }
            break;
        }

        // Standard rule: `selector { decls }`
        let sel_start = i;
        let mut quote: Option<u8> = None;
        while i < len {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' {
                    i = (i + 2).min(len);
                    continue;
                }
                if b == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if b == b'"' || b == b'\'' {
                quote = Some(b);
                i += 1;
                continue;
            }
            if b == b'{' {
                break;
            }
            i += 1;
        }
        if i >= len {
            break;
        }
        let selector_text = input[sel_start..i].trim();
        let (body, after) = extract_braces(input, i);
        i = after;

        if selector_text.is_empty() {
            continue;
        }
        if let Ok(selectors) = parse_selector_list(selector_text) {
            let declarations = parse_declarations(body);
            if !declarations.is_empty() {
                out.push(StyleRule {
                    selector_text: selector_text.to_string(),
                    selectors,
                    declarations,
                    media: media_stack.to_vec(),
                });
            }
        }
    }
}

/// Quote- and parenthesis-safe CSS declaration splitter (handles `data:image/svg+xml;utf8,...`).
fn parse_declarations(body: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<u8> = None;
    let mut pdepth = 0i32;
    let bytes = body.as_bytes();
    let mut i = 0usize;

    while i <= bytes.len() {
        let at_end = i == bytes.len();
        if !at_end {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if b == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            match b {
                b'"' | b'\'' => {
                    quote = Some(b);
                    i += 1;
                    continue;
                }
                b'(' => {
                    pdepth += 1;
                    i += 1;
                    continue;
                }
                b')' => {
                    pdepth = (pdepth - 1).max(0);
                    i += 1;
                    continue;
                }
                b';' if pdepth == 0 => {}
                _ => {
                    i += 1;
                    continue;
                }
            }
        }

        let p = body[start..i].trim();
        start = i + 1;
        i += 1;
        if p.is_empty() {
            continue;
        }
        let Some((prop, raw_val)) = p.split_once(':') else {
            continue;
        };
        let prop_trimmed = prop.trim();
        // Custom properties (`--Foo`) are case-sensitive per CSS Custom Properties spec!
        let prop = if prop_trimmed.starts_with("--") {
            prop_trimmed.to_string()
        } else {
            prop_trimmed.to_ascii_lowercase()
        };
        let mut val = raw_val.trim();
        let mut important = false;
        if let Some(stripped) = val
            .strip_suffix("!important")
            .or_else(|| val.strip_suffix("!IMPORTANT"))
            .or_else(|| {
                if val.len() >= 10 && val[val.len() - 10..].eq_ignore_ascii_case("!important") {
                    Some(&val[..val.len() - 10])
                } else {
                    None
                }
            })
        {
            important = true;
            val = stripped.trim();
        }
        if !prop.is_empty() && !val.is_empty() {
            out.push(Declaration {
                property: prop,
                value: val.to_string(),
                important,
            });
        }
    }
    out
}

fn parse_media_condition(cond: &str) -> MediaCondition {
    let branches = cond
        .split(',')
        .map(parse_media_branch)
        .collect();
    MediaCondition { branches }
}

fn parse_media_branch(raw: &str) -> MediaBranch {
    let lower = raw.trim().to_ascii_lowercase();
    let mut b = MediaBranch::default();
    let body = if let Some(rest) = lower.strip_prefix("not ") {
        b.negated = true;
        rest.trim()
    } else if let Some(rest) = lower.strip_prefix("only ") {
        rest.trim()
    } else {
        lower.as_str()
    };

    if body.starts_with("print") && !body.contains("screen") && !body.contains("all") {
        b.print_only = true;
    } else if body.starts_with("screen") && !body.contains("print") && !body.contains("all") {
        b.screen_only = true;
    }
    if body.contains("prefers-color-scheme") {
        if body.contains("dark") {
            b.prefers_dark = Some(true);
        } else if body.contains("light") {
            b.prefers_dark = Some(false);
        }
    }
    if body.contains("orientation") {
        if body.contains("landscape") {
            b.orientation_landscape = Some(true);
        } else if body.contains("portrait") {
            b.orientation_landscape = Some(false);
        }
    }
    if let Some(idx) = body.find("min-width") {
        b.min_width = extract_px_after(&body[idx..]);
    }
    if let Some(idx) = body.find("max-width") {
        b.max_width = extract_px_after(&body[idx..]);
    }
    if let Some(idx) = body.find("min-height") {
        b.min_height = extract_px_after(&body[idx..]);
    }
    if let Some(idx) = body.find("max-height") {
        b.max_height = extract_px_after(&body[idx..]);
    }
    b
}

fn extract_import_url(prelude: &str) -> Option<String> {
    let rest = prelude.get(7..)?.trim();
    let candidate = if let Some(inner) = rest.strip_prefix("url(").or_else(|| rest.strip_prefix("URL(")) {
        inner.split(')').next()?.trim()
    } else {
        rest.split_ascii_whitespace().next()?
    };
    let clean = candidate.trim_matches(['\'', '"']).trim();
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_string())
    }
}

fn extract_px_after(s: &str) -> Option<f32> {
    let after = s.split_once(':')?.1.trim();
    let num_end = after
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .unwrap_or(after.len());
    let num = after[..num_end].parse::<f32>().ok()?;
    let unit = after[num_end..].trim();
    if unit.starts_with("em") || unit.starts_with("rem") {
        Some(num * 16.0)
    } else {
        Some(num)
    }
}

fn extract_braces(s: &str, open_idx: usize) -> (&str, usize) {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (rel, ch) in s[open_idx..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return (&s[open_idx + 1..open_idx + rel], open_idx + rel + 1);
                }
            }
            _ => {}
        }
    }
    (&s[open_idx + 1..], s.len())
}

fn parse_keyframes(body: &str) -> Vec<KeyframeStop> {
    let mut stops = Vec::new();
    let bytes = body.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let s = i;
        while i < len && bytes[i] != b'{' {
            i += 1;
        }
        if i >= len {
            break;
        }
        let sel = body[s..i].trim().to_string();
        let (inner, after) = extract_braces(body, i);
        i = after;
        let decls = parse_declarations(inner);
        if !sel.is_empty() && !decls.is_empty() {
            stops.push((sel, decls));
        }
    }
    stops
}
