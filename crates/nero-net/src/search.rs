use crate::client::{FetchRequest, HttpClient};
use crate::cookies::CookieJar;
use nero_core::{BrowserProfile, NeroError, Result};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<u64>,
}

/// Fast multi-provider open web search for AI agents & bots:
/// - `wikipedia` (supports any language via `lang`, e.g. `"en"`, `"fa"`, `"de"`)
/// - `hn` (Hacker News Algolia open search API)
/// - `arxiv` (arXiv Open Atom research papers API)
pub async fn search_web(
    http: &HttpClient,
    query: &str,
    limit: usize,
    provider: &str,
    lang: Option<&str>,
    profile: &BrowserProfile,
    cookies: &CookieJar,
) -> Result<Vec<WebSearchResult>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let limit = limit.clamp(1, 30);
    let encoded = utf8_percent_encode(q, NON_ALPHANUMERIC).to_string();
    let ua = "NeroBrowser/0.1 (https://github.com/zarya8096-max/nero-browser; agent-web-search)";

    if provider.eq_ignore_ascii_case("hn") {
        let url = format!("https://hn.algolia.com/api/v1/search?query={encoded}&hitsPerPage={limit}");
        let mut req = FetchRequest::get(url);
        req.headers.push(("Accept".into(), "application/json".into()));
        req.headers.push(("User-Agent".into(), ua.into()));
        let resp = http.fetch(&req, profile, cookies, &[]).await?;
        if resp.status >= 400 {
            return Err(NeroError::Network(format!(
                "Hacker News Algolia API returned HTTP {}",
                resp.status
            )));
        }
        let val: serde_json::Value = serde_json::from_slice(&resp.body)
            .map_err(|e| NeroError::Serialization(format!("hn json: {e}")))?;
        let mut out = Vec::new();
        if let Some(hits) = val.get("hits").and_then(|v| v.as_array()) {
            for hit in hits.iter().take(limit) {
                let title = hit
                    .get("title")
                    .or_else(|| hit.get("story_title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if title.is_empty() {
                    continue;
                }
                let oid = hit.get("objectID").and_then(|v| v.as_str()).unwrap_or("");
                let item_url = hit
                    .get("url")
                    .or_else(|| hit.get("story_url"))
                    .and_then(|v| v.as_str())
                    .filter(|u| !u.is_empty())
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| format!("https://news.ycombinator.com/item?id={oid}"));
                let author = hit.get("author").and_then(|v| v.as_str()).unwrap_or("unknown");
                let comments = hit.get("num_comments").and_then(|v| v.as_u64()).unwrap_or(0);
                let points = hit.get("points").and_then(|v| v.as_u64());
                let raw_snip = hit
                    .get("story_text")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(strip_html_tags)
                    .unwrap_or_else(|| {
                        format!(
                            "by {author} | {} pts | {comments} comments",
                            points.unwrap_or(0)
                        )
                    });
                out.push(WebSearchResult {
                    title: title.to_string(),
                    url: item_url,
                    snippet: truncate_chars(&raw_snip, 240),
                    provider: "hn".into(),
                    published_at: hit
                        .get("created_at")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    score: points,
                });
            }
        }
        return Ok(out);
    }

    if provider.eq_ignore_ascii_case("arxiv") {
        let url = format!(
            "https://export.arxiv.org/api/query?search_query=all:{encoded}&start=0&max_results={limit}"
        );
        let mut req = FetchRequest::get(url);
        req.headers.push(("Accept".into(), "application/atom+xml".into()));
        req.headers.push(("User-Agent".into(), ua.into()));
        let resp = http.fetch(&req, profile, cookies, &[]).await?;
        if resp.status >= 400 {
            return Err(NeroError::Network(format!(
                "arXiv API returned HTTP {}",
                resp.status
            )));
        }
        return Ok(parse_arxiv_atom(&resp.text(), limit));
    }

    // Default: Wikipedia API (`wikipedia`, supports any Wikipedia edition via `lang`)
    let lang_clean = lang
        .map(str::trim)
        .filter(|l| {
            (2..=12).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .unwrap_or("en");

    let url = format!(
        "https://{lang_clean}.wikipedia.org/w/api.php?action=query&list=search&srsearch={encoded}&srlimit={limit}&utf8=1&format=json"
    );
    let mut req = FetchRequest::get(url);
    req.headers.push(("Accept".into(), "application/json".into()));
    req.headers.push(("User-Agent".into(), ua.into()));
    let resp = http.fetch(&req, profile, cookies, &[]).await?;
    if resp.status >= 400 {
        return Err(NeroError::Network(format!(
            "Wikipedia Search API ({lang_clean}) returned HTTP {}",
            resp.status
        )));
    }
    let val: serde_json::Value = serde_json::from_slice(&resp.body)
        .map_err(|e| NeroError::Serialization(format!("wikipedia json: {e}")))?;

    let mut out = Vec::new();
    if let Some(items) = val.pointer("/query/search").and_then(|v| v.as_array()) {
        for it in items.iter().take(limit) {
            let title = it.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            if title.is_empty() {
                continue;
            }
            let slug = title.replace(' ', "_");
            let encoded_slug = utf8_percent_encode(&slug, NON_ALPHANUMERIC).to_string();
            let raw_snippet = it.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
            out.push(WebSearchResult {
                title: title.to_string(),
                url: format!("https://{lang_clean}.wikipedia.org/wiki/{encoded_slug}"),
                snippet: strip_html_tags(raw_snippet),
                provider: format!("wikipedia:{lang_clean}"),
                published_at: it
                    .get("timestamp")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                score: it.get("wordcount").and_then(|v| v.as_u64()),
            });
        }
    }
    Ok(out)
}

pub fn parse_arxiv_atom(xml: &str, limit: usize) -> Vec<WebSearchResult> {
    let mut out = Vec::new();
    for entry in xml.split("<entry>").skip(1).take(limit) {
        let end = entry.find("</entry>").unwrap_or(entry.len());
        let block = &entry[..end];
        let title = collapse_ws(&extract_xml_tag(block, "title").unwrap_or_default());
        let id_url = collapse_ws(&extract_xml_tag(block, "id").unwrap_or_default());
        let summary = collapse_ws(&extract_xml_tag(block, "summary").unwrap_or_default());
        let published = extract_xml_tag(block, "published").map(|s| s.trim().to_string());
        if title.is_empty() || id_url.is_empty() {
            continue;
        }
        out.push(WebSearchResult {
            title,
            url: id_url,
            snippet: truncate_chars(&summary, 280),
            provider: "arxiv".into(),
            published_at: published,
            score: None,
        });
    }
    out
}

fn extract_xml_tag(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start_pos = block.find(&open)?;
    let after_open = block[start_pos + open.len()..].find('>')? + start_pos + open.len() + 1;
    let end_pos = block[after_open..].find(&close)? + after_open;
    Some(decode_basic_entities(&block[after_open..end_pos]))
}

pub fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    collapse_ws(&decode_basic_entities(&out))
}

fn decode_basic_entities(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('\u{2026}');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_search_highlight_tags_and_entities() {
        let raw = "Rust is a &quot;<span class=\"searchmatch\">programming</span>&quot; language &amp; more.";
        assert_eq!(
            strip_html_tags(raw),
            "Rust is a \"programming\" language & more."
        );
    }

    #[test]
    fn parses_arxiv_atom_feed() {
        let xml = r#"<feed><entry><id>http://arxiv.org/abs/1706.03762</id><published>2017-06-12T00:00:00Z</published><title>Attention Is All
        You Need</title><summary>We propose a new &lt;simple&gt; network architecture.</summary></entry></feed>"#;
        let res = parse_arxiv_atom(xml, 5);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].title, "Attention Is All You Need");
        assert_eq!(res[0].url, "http://arxiv.org/abs/1706.03762");
        assert!(res[0].snippet.contains("<simple>"));
    }
}
