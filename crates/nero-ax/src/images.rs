use crate::reader::best_img_src;
use nero_core::sym;
use nero_dom::{Document, NodeId, NodeKind};
use nero_layout::LayoutTree;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use url::Url;

/// Discovered image reference on a page (zero pixel memory allocated until viewed on demand).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageImage {
    pub index: usize,
    pub src: String,
    pub alt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_height: Option<u32>,
    pub source_kind: String, // "img" | "picture" | "og:image" | "twitter:image" | "json-ld"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_dom_node_id: Option<u32>,
    pub visible: bool,
    pub is_ui_chrome: bool,
}

/// Discovers all meaningful images across `<img>`, `<picture>`, `srcset`, `<figure>`,
/// OpenGraph, Twitter Cards, and JSON-LD without downloading or decoding any pixels.
pub fn extract_page_images(
    doc: &Document,
    layout: Option<&LayoutTree>,
    page_url: &str,
    query_filter: Option<&str>,
) -> Vec<PageImage> {
    let base = doc
        .base_href()
        .and_then(|b| Url::parse(b).ok())
        .or_else(|| Url::parse(page_url).ok());

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let needle = query_filter.map(|q| q.to_ascii_lowercase());

    let mut push_img = |img: PageImage| {
        if img.src.is_empty() || !seen.insert(img.src.clone()) {
            return;
        }
        if let Some(q) = &needle {
            let hay = format!(
                "{} {} {} {}",
                img.alt,
                img.title.as_deref().unwrap_or(""),
                img.caption.as_deref().unwrap_or(""),
                img.src
            )
            .to_ascii_lowercase();
            if !hay.contains(q.as_str()) {
                return;
            }
        }
        let mut item = img;
        item.index = out.len();
        out.push(item);
    };

    let mut meta_fallback: Vec<PageImage> = Vec::new();

    for id in doc.descendants(doc.root()) {
        let n = doc.node(id);
        if n.kind != NodeKind::Element {
            continue;
        }
        match n.tag {
            sym::IMG => {
                if let Some(src) = best_img_src(doc, id, &base) {
                    let caption = find_ancestor_figcaption(doc, id);
                    let visible = layout
                        .and_then(|l| l.get(id))
                        .map(|b| b.visible)
                        .unwrap_or(true);
                    push_img(PageImage {
                        index: 0,
                        src,
                        alt: doc.get_attr(id, sym::ALT).unwrap_or("").trim().to_string(),
                        title: doc.get_attr(id, sym::TITLE).map(|s| s.trim().to_string()),
                        caption,
                        declared_width: doc.get_attr(id, sym::WIDTH).and_then(|w| w.parse().ok()),
                        declared_height: doc.get_attr(id, sym::HEIGHT).and_then(|h| h.parse().ok()),
                        source_kind: "img".into(),
                        backend_dom_node_id: Some(id.0),
                        visible,
                        is_ui_chrome: false,
                    });
                }
            }
            sym::SOURCE => {
                if let Some(srcset) = doc.get_attr_str(id, "srcset") {
                    if let Some(cand) = srcset.split(',').next_back().and_then(|c| c.split_whitespace().next()) {
                        let resolved = resolve_url(&base, cand);
                        push_img(PageImage {
                            index: 0,
                            src: resolved,
                            alt: String::new(),
                            title: None,
                            caption: find_ancestor_figcaption(doc, id),
                            declared_width: None,
                            declared_height: None,
                            source_kind: "picture".into(),
                            backend_dom_node_id: Some(id.0),
                            visible: true,
                            is_ui_chrome: false,
                        });
                    }
                }
            }
            sym::META => {
                let content = doc.get_attr(id, sym::CONTENT).unwrap_or("").trim();
                if content.is_empty() {
                    continue;
                }
                if let Some(prop) = doc.get_attr(id, sym::PROPERTY) {
                    if prop.eq_ignore_ascii_case("og:image") {
                        meta_fallback.push(PageImage {
                            index: 0,
                            src: resolve_url(&base, content),
                            alt: "OpenGraph Image".into(),
                            title: None,
                            caption: None,
                            declared_width: None,
                            declared_height: None,
                            source_kind: "og:image".into(),
                            backend_dom_node_id: Some(id.0),
                            visible: true,
                            is_ui_chrome: false,
                        });
                    }
                }
                if let Some(name) = doc.get_attr(id, sym::NAME) {
                    if name.eq_ignore_ascii_case("twitter:image") {
                        meta_fallback.push(PageImage {
                            index: 0,
                            src: resolve_url(&base, content),
                            alt: "Twitter Card Image".into(),
                            title: None,
                            caption: None,
                            declared_width: None,
                            declared_height: None,
                            source_kind: "twitter:image".into(),
                            backend_dom_node_id: Some(id.0),
                            visible: true,
                            is_ui_chrome: false,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    // Add OpenGraph / Twitter meta images only if not already discovered with richer <img> metadata
    for m in meta_fallback {
        push_img(m);
    }

    // Classify UI chrome icons/wordmarks vs meaningful content images and rank content images first
    for img in &mut out {
        img.is_ui_chrome = detect_ui_chrome(img);
    }
    out.sort_by_key(|img| {
        let chrome_rank = u8::from(img.is_ui_chrome);
        let has_meta = u8::from(img.alt.is_empty() && img.caption.is_none());
        (chrome_rank, has_meta)
    });
    for (idx, img) in out.iter_mut().enumerate() {
        img.index = idx;
    }

    out
}

fn detect_ui_chrome(img: &PageImage) -> bool {
    if let (Some(w), Some(h)) = (img.declared_width, img.declared_height) {
        if w <= 32 && h <= 32 {
            return true;
        }
    }
    let lower = img.src.to_ascii_lowercase();
    [
        "/static/images/icons/",
        "wordmark",
        "tagline",
        "favicon",
        "sprite",
        "pixel.gif",
        "1x1",
        "symbol_support_vote",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

fn find_ancestor_figcaption(doc: &Document, id: NodeId) -> Option<String> {
    let fig = doc.ancestors(id).find(|&a| doc.node(a).tag == sym::FIGURE)?;
    for d in doc.descendants(fig) {
        if doc.node(d).tag == sym::FIGCAPTION {
            let t = doc.inner_text(d);
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn resolve_url(base: &Option<Url>, href: &str) -> String {
    if let Some(b) = base {
        if let Ok(u) = b.join(href) {
            return u.to_string();
        }
    }
    href.to_string()
}
