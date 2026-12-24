use nero_core::sym;
use nero_dom::{Document, NodeFlags, NodeId, NodeKind};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArticleSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub level: u8,
    pub text: String,
    pub word_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArticleImage {
    pub src: String,
    pub alt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

/// Ultra-fast Readability-grade extracted article optimized for rapid AI agent & bot reading.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Article {
    pub url: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lead_image: Option<String>,
    pub excerpt: String,
    pub word_count: usize,
    pub reading_time_sec: usize,
    pub estimated_tokens: usize,
    pub markdown: String,
    pub plain_text: String,
    pub sections: Vec<ArticleSection>,
    pub code_blocks: Vec<String>,
    pub quotes: Vec<String>,
    pub images: Vec<ArticleImage>,
}

/// Extracts clean article content in microseconds directly from Nero's flat Arena DOM.
/// Uses Mozilla-Readability-inspired density scoring, semantic landmarks, and boilerplate stripping.
pub fn extract_article(doc: &Document, page_url: &str) -> Article {
    let base = doc
        .base_href()
        .and_then(|b| Url::parse(b).ok())
        .or_else(|| Url::parse(page_url).ok());

    let mut title = doc.title();
    let mut byline = None;
    let mut published_at = None;
    let mut site_name = None;
    let mut lead_image = None;
    let mut meta_desc = None;
    let mut json_ld_body = None;
    let mut json_ld_headline = None;

    let lang = doc
        .document_element()
        .and_then(|h| doc.get_attr(h, sym::LANG))
        .map(|s| s.to_string());

    // 1. Harvest high-signal metadata from <meta> and JSON-LD
    for id in doc.descendants(doc.root()) {
        let n = doc.node(id);
        if n.kind != NodeKind::Element {
            continue;
        }
        if n.tag == sym::META {
            let content = doc.get_attr(id, sym::CONTENT).unwrap_or("").trim();
            if content.is_empty() {
                continue;
            }
            if let Some(prop) = doc.get_attr(id, sym::PROPERTY) {
                match prop.to_ascii_lowercase().as_str() {
                    "og:title" if title.is_empty() || title.len() > content.len() + 12 => {
                        title = content.to_string();
                    }
                    "og:site_name" => site_name = Some(content.to_string()),
                    "og:image" => lead_image = Some(resolve_url(&base, content)),
                    "og:description" if meta_desc.is_none() => meta_desc = Some(content.to_string()),
                    "article:published_time" => published_at = Some(content.to_string()),
                    "article:author" if byline.is_none() => byline = Some(content.to_string()),
                    _ => {}
                }
            }
            if let Some(name) = doc.get_attr(id, sym::NAME) {
                match name.to_ascii_lowercase().as_str() {
                    "author" | "dc.creator" => byline = Some(content.to_string()),
                    "description" if meta_desc.is_none() => meta_desc = Some(content.to_string()),
                    "pubdate" | "publishdate" | "date" if published_at.is_none() => {
                        published_at = Some(content.to_string())
                    }
                    "twitter:image" if lead_image.is_none() => {
                        lead_image = Some(resolve_url(&base, content))
                    }
                    _ => {}
                }
            }
        } else if n.tag == sym::SCRIPT
            && doc
                .get_attr(id, sym::TYPE)
                .map(|t| t.eq_ignore_ascii_case("application/ld+json"))
                .unwrap_or(false)
        {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(doc.text_content(id).trim()) {
                harvest_json_ld(
                    &v,
                    &mut json_ld_headline,
                    &mut byline,
                    &mut published_at,
                    &mut lead_image,
                    &mut json_ld_body,
                    &base,
                );
            }
        } else if n.tag == sym::TIME && published_at.is_none() {
            if let Some(dt) = doc.get_attr_str(id, "datetime") {
                if !dt.trim().is_empty() {
                    published_at = Some(dt.trim().to_string());
                }
            }
        }
    }

    // 2. Pick the highest-scoring article container node
    let root_candidate = pick_main_container(doc);

    // Prefer primary document <h1> (e.g. `#firstHeading` on Wikipedia or <h1> inside main container)
    // over noisy `<title>` with site suffixes (` - Wikipedia`, ` — Site`, ` | Site`).
    let first_heading = doc.get_element_by_id("firstHeading");
    let doc_h1 = first_heading
        .or_else(|| find_first_h1(doc, root_candidate))
        .or_else(|| find_first_h1(doc, doc.root()));
    if let Some(h1) = doc_h1 {
        let h1_text = clean_inline_text(doc, h1);
        let is_authoritative_heading = first_heading.is_some();
        if (is_authoritative_heading && !h1_text.is_empty())
            || (h1_text.len() >= 3
                && (title.is_empty()
                    || title.contains(" | ")
                    || title.contains(" - ")
                    || title.contains(" \u{2014} ")
                    || title.contains(" \u{2013} ")))
        {
            title = h1_text;
        }
    } else if let Some(hl) = json_ld_headline.as_ref() {
        // When no DOM <h1> exists (e.g. JS SPA shells), adopt JSON-LD headline
        title = hl.clone();
    }

    // 3. Walk the winning subtree and extract clean Markdown, sections, quotes, code, and images
    let mut md = String::with_capacity(2048);
    let mut plain = String::with_capacity(2048);
    let mut sections: Vec<ArticleSection> = Vec::new();
    let mut cur_heading: Option<(String, u8)> = None;
    let mut cur_sec_buf = String::new();
    let mut code_blocks = Vec::new();
    let mut quotes = Vec::new();
    let mut images = Vec::new();

    extract_content_recursive(
        doc,
        root_candidate,
        &base,
        &mut md,
        &mut plain,
        &mut sections,
        &mut cur_heading,
        &mut cur_sec_buf,
        &mut code_blocks,
        &mut quotes,
        &mut images,
        0,
    );

    flush_section(&mut sections, &mut cur_heading, &mut cur_sec_buf);

    let mut clean_md = normalize_blank_lines(&md);
    let mut clean_plain = normalize_whitespace(&plain);
    // Fallback to JSON-LD `articleBody` when SPA shells have sparse DOM text
    if clean_plain.split_whitespace().count() < 30 {
        if let Some(ld_body) = json_ld_body {
            if ld_body.split_whitespace().count() > clean_plain.split_whitespace().count() {
                clean_plain = normalize_whitespace(&ld_body);
                clean_md = clean_plain.clone();
                if let Some(hl) = json_ld_headline {
                    title = hl;
                }
            }
        }
    }
    let word_count = clean_plain.split_whitespace().count();
    let reading_time_sec = ((word_count as f64 / 230.0) * 60.0).ceil() as usize;
    // Standard LLM token approximation (~1.33 tokens per English word, or bytes/3.8 for UTF-8)
    let estimated_tokens = (word_count * 4 / 3).max(clean_md.len() / 4);

    let excerpt = meta_desc.unwrap_or_else(|| {
        let mut s: String = clean_plain.chars().take(240).collect();
        if clean_plain.chars().count() > 240 {
            s.push('\u{2026}');
        }
        s
    });

    if lead_image.is_none() {
        lead_image = images.first().map(|i| i.src.clone());
    }

    Article {
        url: page_url.to_string(),
        title,
        byline,
        published_at,
        site_name,
        lang,
        lead_image,
        excerpt,
        word_count,
        reading_time_sec,
        estimated_tokens,
        markdown: clean_md,
        plain_text: clean_plain,
        sections,
        code_blocks,
        quotes,
        images,
    }
}

fn harvest_json_ld(
    v: &serde_json::Value,
    headline: &mut Option<String>,
    byline: &mut Option<String>,
    published_at: &mut Option<String>,
    lead_image: &mut Option<String>,
    article_body: &mut Option<String>,
    base: &Option<Url>,
) {
    if let Some(arr) = v.as_array() {
        for item in arr {
            harvest_json_ld(item, headline, byline, published_at, lead_image, article_body, base);
        }
        return;
    }
    if let Some(graph) = v.get("@graph").and_then(|g| g.as_array()) {
        for item in graph {
            harvest_json_ld(item, headline, byline, published_at, lead_image, article_body, base);
        }
    }
    if article_body.is_none() {
        if let Some(body) = v.get("articleBody").and_then(|x| x.as_str()) {
            if body.len() >= 80 {
                *article_body = Some(body.to_string());
            }
        }
    }
    if headline.is_none() {
        if let Some(hl) = v.get("headline").and_then(|x| x.as_str()) {
            if !hl.trim().is_empty() {
                *headline = Some(hl.trim().to_string());
            }
        }
    }
    if published_at.is_none() {
        if let Some(dp) = v.get("datePublished").and_then(|x| x.as_str()) {
            *published_at = Some(dp.to_string());
        }
    }
    if byline.is_none() {
        if let Some(author) = v.get("author") {
            if let Some(s) = author.as_str() {
                *byline = Some(s.to_string());
            } else if let Some(name) = author.get("name").and_then(|x| x.as_str()) {
                *byline = Some(name.to_string());
            } else if let Some(first) = author.as_array().and_then(|a| a.first()) {
                if let Some(name) = first.get("name").and_then(|x| x.as_str()) {
                    *byline = Some(name.to_string());
                }
            }
        }
    }
    if lead_image.is_none() {
        if let Some(img) = v.get("image") {
            let src = img
                .as_str()
                .or_else(|| img.get("url").and_then(|u| u.as_str()))
                .or_else(|| img.as_array().and_then(|a| a.first()).and_then(|x| x.as_str()));
            if let Some(u) = src {
                *lead_image = Some(resolve_url(base, u));
            }
        }
    }
}

fn pick_main_container(doc: &Document) -> NodeId {
    // Explicit high-confidence CMS/Wikipedia main article containers
    if let Some(mw) = doc.get_element_by_id("mw-content-text") {
        // Prefer inner `.mw-parser-output` inside `#mw-content-text` when present
        for d in doc.descendants(mw) {
            if doc.node(d).kind == NodeKind::Element && doc.has_class(d, "mw-parser-output") {
                return d;
            }
        }
        return mw;
    }

    let body = doc.body().unwrap_or_else(|| doc.root());
    let mut candidates: Vec<(NodeId, f64, usize)> = Vec::new();

    for id in doc.descendants(body) {
        let n = doc.node(id);
        if n.kind != NodeKind::Element {
            continue;
        }
        if !matches!(n.tag, sym::ARTICLE | sym::MAIN | sym::SECTION | sym::DIV) {
            continue;
        }
        if is_boilerplate_node(doc, id) {
            continue;
        }
        let score = score_container(doc, id);
        if score > 0.0 {
            let depth = doc.ancestors(id).count();
            candidates.push((id, score, depth));
        }
    }

    if candidates.is_empty() {
        return body;
    }

    // Prefer the highest-scoring container, breaking near-ties (>=88% of max score)
    // in favor of the deeper/tighter container (avoiding picking single subsections).
    let max_score = candidates
        .iter()
        .map(|(_, s, _)| *s)
        .fold(0.0f64, f64::max);

    candidates
        .into_iter()
        .filter(|(_, s, _)| *s >= max_score * 0.88)
        .max_by(|a, b| {
            a.2.cmp(&b.2)
                .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        })
        .map(|(id, _, _)| id)
        .unwrap_or(body)
}

fn score_container(doc: &Document, id: NodeId) -> f64 {
    let n = doc.node(id);
    let mut score = match n.tag {
        sym::ARTICLE => 50.0,
        sym::MAIN => 40.0,
        sym::SECTION => 5.0,
        _ => 0.0,
    };

    if let Some(role) = doc.get_attr(id, sym::ROLE) {
        if role.eq_ignore_ascii_case("main") || role.eq_ignore_ascii_case("article") {
            score += 30.0;
        }
    }

    // Positive / negative class & id heuristics
    let id_cls = format!(
        "{} {}",
        doc.id_attr(id).unwrap_or(""),
        doc.class_attr(id).unwrap_or("")
    )
    .to_ascii_lowercase();

    for pos in ["article", "content", "post", "entry", "story", "body", "prose", "markdown", "mw-parser-output"] {
        if id_cls.contains(pos) {
            score += 20.0;
            break;
        }
    }
    for neg in ["nav", "sidebar", "footer", "header", "comment", "cookie", "promo", "banner", "menu", "modal", "popup", "related", "share", "toc", "reflist", "catlinks"] {
        if id_cls.contains(neg) {
            score -= 55.0;
            break;
        }
    }

    // Text density & paragraph cadence (unbounded concave scaling so full articles beat single subsections)
    let mut p_chars = 0usize;
    let mut link_chars = 0usize;
    let mut commas = 0usize;
    let mut p_count = 0usize;

    for d in doc.descendants(id) {
        let dn = doc.node(d);
        if dn.kind != NodeKind::Element {
            continue;
        }
        if dn.tag == sym::P {
            let txt = doc.inner_text(d);
            if txt.len() >= 25 {
                p_count += 1;
                p_chars += txt.len();
                commas += txt.matches(',').count() + txt.matches('،').count();
            }
        } else if dn.tag == sym::A {
            link_chars += doc.inner_text(d).len();
        }
    }

    if p_chars == 0 {
        let total = doc.inner_text(id);
        let len = total.len();
        if len < 80 {
            return -10.0;
        }
        let link_density = link_chars as f64 / len.max(1) as f64;
        return (score + (len as f64).powf(0.7)) * (1.0 - link_density.min(0.9));
    }

    let link_density = link_chars as f64 / p_chars.max(1) as f64;
    score += (p_count as f64) * 5.0;
    score += (p_chars as f64).powf(0.75);
    score += (commas as f64).min(120.0) * 1.5;
    score * (1.0 - link_density.min(0.85))
}

fn is_boilerplate_node(doc: &Document, id: NodeId) -> bool {
    let n = doc.node(id);
    if n.flags.contains(NodeFlags::HIDDEN) {
        return true;
    }
    if matches!(
        n.tag,
        sym::SCRIPT
            | sym::STYLE
            | sym::NOSCRIPT
            | sym::TEMPLATE
            | sym::NAV
            | sym::FOOTER
            | sym::ASIDE
            | sym::SVG
            | sym::IFRAME
            | sym::FORM
    ) {
        return true;
    }
    if doc.get_attr(id, sym::ARIA_HIDDEN) == Some("true") {
        return true;
    }
    if let Some(role) = doc.get_attr(id, sym::ROLE) {
        if matches!(
            role.to_ascii_lowercase().as_str(),
            "navigation" | "banner" | "contentinfo" | "complementary" | "search"
        ) {
            return true;
        }
    }
    let id_cls = format!(
        "{} {}",
        doc.id_attr(id).unwrap_or(""),
        doc.class_attr(id).unwrap_or("")
    )
    .to_ascii_lowercase();
    [
        "cookie-banner",
        "newsletter-signup",
        "social-share",
        "advertisement",
        "ad-slot",
        "comments-section",
        "mw-editsection",
        "mw-jump-link",
        "navbox",
        "catlinks",
        "printfooter",
        "mw-indicators",
        "noprint",
        "shortdescription",
    ]
    .iter()
    .any(|pat| id_cls.contains(pat))
}

fn find_first_h1(doc: &Document, root: NodeId) -> Option<NodeId> {
    doc.descendants(root)
        .find(|&id| doc.node(id).kind == NodeKind::Element && doc.node(id).tag == sym::H1)
}

/// Extracts normalized text inside an inline/heading element while stripping boilerplate
/// children (e.g. `.mw-editsection`, `<style>`, `<script>`, `aria-hidden="true"`).
fn clean_inline_text(doc: &Document, root: NodeId) -> String {
    fn walk(doc: &Document, id: NodeId, out: &mut String, depth: usize) {
        if depth > 64 {
            return;
        }
        match doc.node(id).kind {
            NodeKind::Text => {
                let t = doc.node_text(id);
                if !t.is_empty() {
                    out.push_str(t);
                }
            }
            NodeKind::Element => {
                if is_boilerplate_node(doc, id) {
                    return;
                }
                for c in doc.children(id) {
                    walk(doc, c, out, depth + 1);
                }
            }
            _ => {}
        }
    }
    let mut raw = String::new();
    for c in doc.children(root) {
        walk(doc, c, &mut raw, 0);
    }
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[allow(clippy::too_many_arguments)]
fn extract_content_recursive(
    doc: &Document,
    id: NodeId,
    base: &Option<Url>,
    md: &mut String,
    plain: &mut String,
    sections: &mut Vec<ArticleSection>,
    cur_heading: &mut Option<(String, u8)>,
    cur_sec_buf: &mut String,
    code_blocks: &mut Vec<String>,
    quotes: &mut Vec<String>,
    images: &mut Vec<ArticleImage>,
    depth: usize,
) {
    if depth > 128 {
        return;
    }
    let n = doc.node(id);
    match n.kind {
        NodeKind::Text => {
            let t = doc.node_text(id);
            let collapsed: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
            if !collapsed.is_empty() {
                push_spaced(md, &collapsed);
                push_spaced(plain, &collapsed);
                push_spaced(cur_sec_buf, &collapsed);
            }
        }
        NodeKind::Element => {
            if is_boilerplate_node(doc, id) {
                return;
            }
            match n.tag {
                sym::H1 | sym::H2 | sym::H3 | sym::H4 | sym::H5 | sym::H6 => {
                    let level = match n.tag {
                        sym::H1 => 1,
                        sym::H2 => 2,
                        sym::H3 => 3,
                        sym::H4 => 4,
                        sym::H5 => 5,
                        _ => 6,
                    };
                    let text = clean_inline_text(doc, id);
                    if !text.is_empty() {
                        flush_section(sections, cur_heading, cur_sec_buf);
                        *cur_heading = Some((text.clone(), level));
                        let hashes = "#".repeat(level as usize);
                        md.push_str(&format!("\n\n{hashes} {text}\n\n"));
                        plain.push_str(&format!("\n{text}\n"));
                    }
                }
                sym::P => {
                    let txt = clean_inline_text(doc, id);
                    if !txt.is_empty() {
                        md.push_str("\n\n");
                        for c in doc.children(id) {
                            extract_content_recursive(
                                doc, c, base, md, plain, sections, cur_heading, cur_sec_buf,
                                code_blocks, quotes, images, depth + 1,
                            );
                        }
                        md.push_str("\n\n");
                        plain.push('\n');
                        cur_sec_buf.push('\n');
                    }
                }
                sym::OL => {
                    md.push('\n');
                    let mut idx = 1usize;
                    for c in doc.element_children(id) {
                        if doc.node(c).tag == sym::LI {
                            md.push_str(&format!("\n{idx}. "));
                            plain.push('\n');
                            cur_sec_buf.push('\n');
                            for gc in doc.children(c) {
                                extract_content_recursive(
                                    doc, gc, base, md, plain, sections, cur_heading, cur_sec_buf,
                                    code_blocks, quotes, images, depth + 1,
                                );
                            }
                            idx += 1;
                        }
                    }
                    md.push('\n');
                }
                sym::TABLE => {
                    if is_layout_table(doc, id) {
                        for c in doc.children(id) {
                            extract_content_recursive(
                                doc, c, base, md, plain, sections, cur_heading, cur_sec_buf,
                                code_blocks, quotes, images, depth + 1,
                            );
                        }
                    } else {
                        render_article_table(doc, id, md, plain, cur_sec_buf);
                    }
                }
                sym::STRONG | sym::B => {
                    let t = clean_inline_text(doc, id);
                    if !t.is_empty() {
                        push_spaced(md, &format!("**{t}**"));
                        push_spaced(plain, &t);
                        push_spaced(cur_sec_buf, &t);
                    }
                }
                sym::EM | sym::I => {
                    let t = clean_inline_text(doc, id);
                    if !t.is_empty() {
                        push_spaced(md, &format!("*{t}*"));
                        push_spaced(plain, &t);
                        push_spaced(cur_sec_buf, &t);
                    }
                }
                sym::LI => {
                    md.push_str("\n- ");
                    plain.push('\n');
                    cur_sec_buf.push('\n');
                    for c in doc.children(id) {
                        extract_content_recursive(
                            doc, c, base, md, plain, sections, cur_heading, cur_sec_buf,
                            code_blocks, quotes, images, depth + 1,
                        );
                    }
                }
                sym::BLOCKQUOTE => {
                    let t = clean_inline_text(doc, id);
                    if !t.is_empty() {
                        quotes.push(t.clone());
                        md.push_str(&format!("\n\n> {t}\n\n"));
                        plain.push_str(&format!("\n{t}\n"));
                        cur_sec_buf.push_str(&format!("\n{t}\n"));
                    }
                }
                sym::PRE => {
                    let code = doc.text_content(id).trim().to_string();
                    if !code.is_empty() {
                        code_blocks.push(code.clone());
                        md.push_str(&format!("\n\n```\n{code}\n```\n\n"));
                        plain.push_str(&format!("\n{code}\n"));
                    }
                }
                sym::CODE => {
                    let code = doc.text_content(id).trim().to_string();
                    if !code.is_empty() {
                        md.push_str(&format!(" `{code}` "));
                        push_spaced(plain, &code);
                        push_spaced(cur_sec_buf, &code);
                    }
                }
                sym::A => {
                    let text = clean_inline_text(doc, id);
                    if let Some(href) = doc.get_attr(id, sym::HREF) {
                        if !text.is_empty() {
                            md.push_str(&format!(" [{text}]({}) ", resolve_url(base, href)));
                            push_spaced(plain, &text);
                            push_spaced(cur_sec_buf, &text);
                        }
                    } else if !text.is_empty() {
                        push_spaced(md, &text);
                        push_spaced(plain, &text);
                        push_spaced(cur_sec_buf, &text);
                    }
                }
                sym::FIGURE => {
                    let mut caption = None;
                    for d in doc.descendants(id) {
                        if doc.node(d).tag == sym::FIGCAPTION {
                            let c = doc.inner_text(d);
                            if !c.is_empty() {
                                caption = Some(c);
                            }
                        }
                    }
                    for d in doc.descendants(id) {
                        if doc.node(d).tag == sym::IMG {
                            if let Some(src) = best_img_src(doc, d, base) {
                                let alt = doc.get_attr(d, sym::ALT).unwrap_or("").trim().to_string();
                                images.push(ArticleImage {
                                    src: src.clone(),
                                    alt: alt.clone(),
                                    caption: caption.clone(),
                                });
                                md.push_str(&format!("\n![{alt}]({src})\n"));
                            }
                        }
                    }
                }
                sym::IMG => {
                    if let Some(src) = best_img_src(doc, id, base) {
                        let alt = doc.get_attr(id, sym::ALT).unwrap_or("").trim().to_string();
                        images.push(ArticleImage {
                            src: src.clone(),
                            alt: alt.clone(),
                            caption: None,
                        });
                        if !alt.is_empty() {
                            md.push_str(&format!("\n![{alt}]({src})\n"));
                        }
                    }
                }
                sym::BR => {
                    md.push('\n');
                    plain.push('\n');
                }
                _ => {
                    for c in doc.children(id) {
                        extract_content_recursive(
                            doc, c, base, md, plain, sections, cur_heading, cur_sec_buf,
                            code_blocks, quotes, images, depth + 1,
                        );
                    }
                }
            }
        }
        _ => {}
    }
}

fn is_layout_table(doc: &Document, table_id: NodeId) -> bool {
    let mut has_th = false;
    let mut has_nested_table = false;
    let mut cell_chars_max = 0usize;
    for d in doc.descendants(table_id) {
        if d == table_id {
            continue;
        }
        let t = doc.node(d).tag;
        if t == sym::TABLE {
            has_nested_table = true;
            break;
        }
        if t == sym::TH {
            has_th = true;
        }
        if t == sym::TD {
            let len = clean_inline_text(doc, d).len();
            if len > cell_chars_max {
                cell_chars_max = len;
            }
        }
    }
    has_nested_table || (!has_th && cell_chars_max > 400)
}

fn render_article_table(
    doc: &Document,
    table_id: NodeId,
    md: &mut String,
    plain: &mut String,
    cur_sec_buf: &mut String,
) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for tr in doc.descendants(table_id) {
        if doc.node(tr).tag != sym::TR {
            continue;
        }
        let mut cells = Vec::new();
        for c in doc.element_children(tr) {
            let t = doc.node(c).tag;
            if t == sym::TH || t == sym::TD {
                cells.push(clean_inline_text(doc, c).replace('|', "\\|"));
            }
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
    }
    if rows.is_empty() {
        return;
    }
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1);
    md.push_str("\n\n");
    for (r_idx, row) in rows.iter().enumerate() {
        md.push('|');
        for ci in 0..cols {
            let cell = row.get(ci).map(String::as_str).unwrap_or("");
            md.push_str(&format!(" {cell} |"));
        }
        md.push('\n');
        if r_idx == 0 {
            md.push('|');
            for _ in 0..cols {
                md.push_str(" --- |");
            }
            md.push('\n');
        }
        let line = row.join(" | ");
        plain.push_str(&format!("\n{line}"));
        cur_sec_buf.push_str(&format!("\n{line}"));
    }
    md.push('\n');
}

fn flush_section(
    sections: &mut Vec<ArticleSection>,
    cur_heading: &mut Option<(String, u8)>,
    cur_buf: &mut String,
) {
    let text = normalize_whitespace(cur_buf);
    cur_buf.clear();
    let heading_info = cur_heading.take();
    if text.is_empty() && heading_info.is_none() {
        return;
    }
    let word_count = text.split_whitespace().count();
    let (heading, level) = match heading_info {
        Some((h, l)) => (Some(h), l),
        None => (None, 0),
    };
    sections.push(ArticleSection {
        heading,
        level,
        text,
        word_count,
    });
}

pub(crate) fn best_img_src(doc: &Document, id: NodeId, base: &Option<Url>) -> Option<String> {
    // Prefer data-src / lazy-load attributes if src is empty or tiny data: placeholder
    let raw = doc
        .get_attr(id, sym::SRC)
        .filter(|s| !s.trim().is_empty() && !s.starts_with("data:image/gif;base64,R0lGOD"))
        .or_else(|| doc.get_attr_str(id, "data-src"))
        .or_else(|| doc.get_attr_str(id, "data-original"))
        .or_else(|| doc.get_attr_str(id, "data-lazy-src"))
        .or_else(|| {
            doc.get_attr_str(id, "srcset").and_then(|ss| {
                ss.split(',')
                    .next_back()
                    .and_then(|cand| cand.split_whitespace().next())
            })
        })?;
    Some(resolve_url(base, raw.trim()))
}

fn resolve_url(base: &Option<Url>, href: &str) -> String {
    if href.is_empty() {
        return String::new();
    }
    if let Some(b) = base {
        if let Ok(u) = b.join(href) {
            return u.to_string();
        }
    }
    href.to_string()
}

fn push_spaced(out: &mut String, s: &str) {
    if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
        out.push(' ');
    }
    out.push_str(s);
}

fn normalize_blank_lines(s: &str) -> String {
    let mut clean = String::with_capacity(s.len());
    let mut blanks = 0usize;
    for line in s.lines() {
        let t = line.trim();
        if t.is_empty() {
            blanks += 1;
            if blanks <= 1 && !clean.is_empty() {
                clean.push('\n');
            }
        } else {
            blanks = 0;
            clean.push_str(t);
            clean.push('\n');
        }
    }
    clean.trim().to_string()
}

fn normalize_whitespace(s: &str) -> String {
    s.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nero_dom::parse_html;

    #[test]
    fn extracts_clean_article_stripping_nav_and_sidebar() {
        let html = r#"<!DOCTYPE html>
        <html lang="en">
        <head>
          <title>Nero Fast Reader — Tech News</title>
          <meta name="author" content="Ada Lovelace">
          <meta property="og:site_name" content="Tech News">
          <meta property="article:published_time" content="2026-12-11T10:00:00Z">
        </head>
        <body>
          <nav><a href="/">Home</a><a href="/about">About</a><a href="/login">Login</a></nav>
          <aside class="sidebar"><p>Subscribe to our newsletter right now!</p></aside>
          <article>
            <h1>How Arena DOM Cuts Memory by 1000x</h1>
            <p>Modern AI agents need to inspect thousands of pages without burning hundreds of gigabytes of RAM, and flat arena structures solve this cleanly.</p>
            <h2>Key Architecture</h2>
            <p>By storing nodes, attributes, and text slabs contiguously, cache locality skyrockets while LZ4 freezing shrinks idle pages to a few kilobytes.</p>
            <blockquote>Memory efficiency unlocks massive autonomous concurrency.</blockquote>
            <pre><code>let doc = parse_html(src);</code></pre>
            <figure><img src="/img/bench.png" alt="Benchmark chart"><figcaption>10,000 tabs under 100 MB</figcaption></figure>
          </article>
          <footer>Copyright 2026</footer>
        </body>
        </html>"#;

        let doc = parse_html(html);
        let art = extract_article(&doc, "https://news.nero.local/posts/arena-dom");
        assert_eq!(art.title, "How Arena DOM Cuts Memory by 1000x");
        assert_eq!(art.byline.as_deref(), Some("Ada Lovelace"));
        assert_eq!(art.site_name.as_deref(), Some("Tech News"));
        assert!(art.plain_text.contains("flat arena structures"));
        assert!(!art.plain_text.contains("Subscribe to our newsletter"));
        assert!(!art.plain_text.contains("Copyright 2026"));
        assert_eq!(art.quotes.len(), 1);
        assert_eq!(art.code_blocks.len(), 1);
        assert_eq!(art.images.len(), 1);
        assert_eq!(art.images[0].src, "https://news.nero.local/img/bench.png");
        assert_eq!(art.images[0].caption.as_deref(), Some("10,000 tabs under 100 MB"));
        assert!(art.word_count >= 35);
    }

    #[test]
    fn unwraps_nested_layout_tables_instead_of_flattening() {
        let html = r#"<!DOCTYPE html><html><body>
          <table id="outer">
            <tr><td><table><tr><td>1. <a href="https://example.org/a">Story One</a></td></tr>
            <tr><td>2. <a href="https://example.org/b">Story Two</a></td></tr></table></td></tr>
          </table>
        </body></html>"#;
        let doc = parse_html(html);
        let art = extract_article(&doc, "https://news.example/");
        assert!(art.plain_text.contains("Story One"));
        assert!(art.plain_text.contains("Story Two"));
        assert!(art
            .markdown
            .lines()
            .any(|l| l.contains("Story One") && !l.contains("Story Two")));
    }
}
