use crate::selector::{parse_selector_list, SelectorList};
use nero_core::Viewport;

#[derive(Debug, Clone)]
pub struct Declaration {
    pub property: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MediaCondition {
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub print_only: bool,
    pub dark_only: bool,
}

impl MediaCondition {
    pub fn matches(&self, viewport: Viewport) -> bool {
        if self.print_only || self.dark_only {
            return false;
        }
        let w = viewport.width as f32;
        if let Some(min) = self.min_width {
            if w < min {
                return false;
            }
        }
        if let Some(max) = self.max_width {
            if w > max {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct StyleRule {
    pub selector_text: String,
    pub selectors: SelectorList,
    pub declarations: Vec<Declaration>,
    pub media: Option<MediaCondition>,
}

#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub rules: Vec<StyleRule>,
    pub imports: Vec<String>,
}

impl Stylesheet {
    pub fn parse(css: &str) -> Self {
        let cleaned = strip_comments(css);
        let mut rules = Vec::new();
        let mut imports = Vec::new();
        parse_block(&cleaned, None, &mut rules, &mut imports);
        Self { rules, imports }
    }
}

pub fn parse_inline_style(style: &str) -> Vec<Declaration> {
    parse_declarations(style)
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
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
    media: Option<MediaCondition>,
    out: &mut Vec<StyleRule>,
    imports: &mut Vec<String>,
) {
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
            while i < len && bytes[i] != b'{' && bytes[i] != b';' {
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
                if let Some(cond_str) = prelude
                    .strip_prefix("@media")
                    .or_else(|| prelude.strip_prefix("@MEDIA"))
                {
                    let cond = parse_media_condition(cond_str);
                    parse_block(inner, Some(cond), out, imports);
                } else if lower.starts_with("@supports")
                    || lower.starts_with("@layer")
                    || lower.starts_with("@scope")
                {
                    // Unwrap modern CSS cascade/feature blocks
                    parse_block(inner, media.clone(), out, imports);
                }
                continue;
            }
            break;
        }

        // Standard rule: `selector { decls }`
        let sel_start = i;
        while i < len && bytes[i] != b'{' {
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
                    media: media.clone(),
                });
            }
        }
    }
}

fn parse_declarations(body: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    for part in body.split(';') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Some((prop, raw_val)) = p.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        let mut val = raw_val.trim();
        let mut important = false;
        if let Some(stripped) = val
            .strip_suffix("!important")
            .or_else(|| val.strip_suffix("!IMPORTANT"))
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
    let lower = cond.to_ascii_lowercase();
    let mut mc = MediaCondition::default();
    if lower.contains("print") && !lower.contains("screen") && !lower.contains("all") {
        mc.print_only = true;
    }
    if lower.contains("prefers-color-scheme") && lower.contains("dark") {
        mc.dark_only = true;
    }
    if let Some(idx) = lower.find("min-width") {
        mc.min_width = extract_px_after(&lower[idx..]);
    }
    if let Some(idx) = lower.find("max-width") {
        mc.max_width = extract_px_after(&lower[idx..]);
    }
    mc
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
    let num: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    num.parse::<f32>().ok()
}

fn extract_braces(s: &str, open_idx: usize) -> (&str, usize) {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for (rel, ch) in s[open_idx..].char_indices() {
        if let Some(q) = quote {
            if ch == q {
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
