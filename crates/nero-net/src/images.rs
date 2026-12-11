use crate::client::{FetchRequest, HttpClient};
use crate::cookies::CookieJar;
use base64::Engine;
use bytes::Bytes;
use nero_core::{BrowserProfile, NeroError, Result};
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageMetadata {
    pub format: String,
    pub mime_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub byte_len: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewedImage {
    pub url: String,
    pub meta: ImageMetadata,
    pub from_cache: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageSearchResult {
    pub title: String,
    pub image_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_page: Option<String>,
    pub provider: String,
}

#[derive(Debug, Clone)]
pub struct CachedImage {
    pub url: String,
    pub bytes: Bytes,
    pub meta: ImageMetadata,
}

/// Strictly bounded global LRU image cache (default 16 MiB total across the entire fleet)
/// so agents can view images on demand without ever threatening the < 1 GB RAM ceiling.
pub struct BoundedImageCache {
    max_total_bytes: usize,
    max_single_bytes: usize,
    inner: Mutex<ImageCacheInner>,
}

#[derive(Default)]
struct ImageCacheInner {
    map: HashMap<String, Arc<CachedImage>>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl Default for BoundedImageCache {
    fn default() -> Self {
        Self::new(16 * 1024 * 1024, 4 * 1024 * 1024)
    }
}

impl BoundedImageCache {
    pub fn new(max_total_bytes: usize, max_single_bytes: usize) -> Self {
        Self {
            max_total_bytes,
            max_single_bytes,
            inner: Mutex::new(ImageCacheInner::default()),
        }
    }

    pub fn max_single_bytes(&self) -> usize {
        self.max_single_bytes
    }

    pub fn get(&self, url: &str) -> Option<Arc<CachedImage>> {
        self.inner.lock().map.get(url).cloned()
    }

    pub fn insert(&self, url: String, bytes: Bytes, meta: ImageMetadata) -> Arc<CachedImage> {
        let entry = Arc::new(CachedImage {
            url: url.clone(),
            bytes: bytes.clone(),
            meta,
        });
        let sz = bytes.len();
        if sz > self.max_single_bytes || sz > self.max_total_bytes {
            return entry;
        }

        let mut g = self.inner.lock();
        if let Some(old) = g.map.remove(&url) {
            g.total_bytes = g.total_bytes.saturating_sub(old.bytes.len());
        }
        while g.total_bytes + sz > self.max_total_bytes {
            let Some(oldest_key) = g.order.pop_front() else {
                break;
            };
            if let Some(evicted) = g.map.remove(&oldest_key) {
                g.total_bytes = g.total_bytes.saturating_sub(evicted.bytes.len());
            }
        }
        g.total_bytes += sz;
        g.order.push_back(url.clone());
        g.map.insert(url, Arc::clone(&entry));
        entry
    }

    pub fn stats(&self) -> (usize, usize, usize) {
        let g = self.inner.lock();
        (g.map.len(), g.total_bytes, self.max_total_bytes)
    }

    pub fn clear(&self) {
        let mut g = self.inner.lock();
        g.map.clear();
        g.order.clear();
        g.total_bytes = 0;
    }
}

/// Fetches an image on demand, enforces size caps, extracts exact format & dimensions
/// from raw headers (zero pixel decoding), and caches it in the bounded 16 MiB LRU cache.
pub async fn fetch_image_for_view(
    http: &HttpClient,
    cache: &BoundedImageCache,
    url: &str,
    include_base64: bool,
    profile: &BrowserProfile,
    cookies: &CookieJar,
) -> Result<ViewedImage> {
    if let Some(hit) = cache.get(url) {
        let b64 = if include_base64 {
            Some(base64::engine::general_purpose::STANDARD.encode(&hit.bytes))
        } else {
            None
        };
        return Ok(ViewedImage {
            url: url.to_string(),
            meta: hit.meta.clone(),
            from_cache: true,
            base64: b64,
        });
    }

    let mut req = FetchRequest::get(url);
    req.timeout = Duration::from_secs(15);
    req.headers.push((
        "Accept".into(),
        "image/avif,image/webp,image/png,image/jpeg,image/gif,image/svg+xml,*/*;q=0.8".into(),
    ));
    if url.contains("wikimedia.org") || url.contains("wikipedia.org") {
        req.headers.push((
            "User-Agent".into(),
            "NeroBrowser/0.1 (https://github.com/zarya8096-max/nero-browser; agent-image-viewer)"
                .into(),
        ));
    }

    let resp = http.fetch(&req, profile, cookies, &[]).await?;
    if resp.status >= 400 {
        return Err(NeroError::Network(format!(
            "image fetch failed with HTTP {}: {url}",
            resp.status
        )));
    }
    if resp.body.len() > cache.max_single_bytes() {
        return Err(NeroError::MemoryBudgetExceeded(format!(
            "image exceeds {} byte cap ({} bytes)",
            cache.max_single_bytes(),
            resp.body.len()
        )));
    }

    let meta = inspect_image_header(&resp.body, Some(&resp.content_type));
    let b64 = if include_base64 {
        Some(base64::engine::general_purpose::STANDARD.encode(&resp.body))
    } else {
        None
    };
    cache.insert(url.to_string(), resp.body, meta.clone());

    Ok(ViewedImage {
        url: url.to_string(),
        meta,
        from_cache: false,
        base64: b64,
    })
}

/// Searches public images via Wikimedia Commons API (open, structured, ranked by relevance,
/// filtered strictly to `image/*` MIME types), NASA Open Images API (`provider="nasa"`),
/// or Openverse API (`provider="openverse"`).
pub async fn search_web_images(
    http: &HttpClient,
    query: &str,
    limit: usize,
    provider: &str,
    profile: &BrowserProfile,
    cookies: &CookieJar,
) -> Result<Vec<ImageSearchResult>> {
    let limit = limit.clamp(1, 30);
    let encoded = utf8_percent_encode(query.trim(), NON_ALPHANUMERIC).to_string();
    let api_ua = "NeroBrowser/0.1 (https://github.com/zarya8096-max/nero-browser; agent-image-search)";

    if provider.eq_ignore_ascii_case("nasa") {
        let url = format!(
            "https://images-api.nasa.gov/search?q={encoded}&media_type=image&page_size={limit}"
        );
        let mut req = FetchRequest::get(url);
        req.headers.push(("Accept".into(), "application/json".into()));
        req.headers.push(("User-Agent".into(), api_ua.into()));
        let resp = http.fetch(&req, profile, cookies, &[]).await?;
        if resp.status >= 400 {
            return Err(NeroError::Network(format!(
                "NASA Images API returned HTTP {}",
                resp.status
            )));
        }
        let val: serde_json::Value = serde_json::from_slice(&resp.body)
            .map_err(|e| NeroError::Serialization(format!("nasa json: {e}")))?;
        let mut results = Vec::new();
        if let Some(items) = val.pointer("/collection/items").and_then(|v| v.as_array()) {
            for item in items.iter().take(limit) {
                let data = item.get("data").and_then(|v| v.as_array()).and_then(|a| a.first());
                let link = item.get("links").and_then(|v| v.as_array()).and_then(|a| a.first());
                let Some(img_url) = link.and_then(|l| l.get("href")).and_then(|v| v.as_str()) else {
                    continue;
                };
                let title = data
                    .and_then(|d| d.get("title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("NASA Image")
                    .to_string();
                results.push(ImageSearchResult {
                    title,
                    image_url: img_url.to_string(),
                    thumb_url: Some(img_url.to_string()),
                    width: None,
                    height: None,
                    mime_type: Some("image/jpeg".into()),
                    source_page: data
                        .and_then(|d| d.get("nasa_id"))
                        .and_then(|v| v.as_str())
                        .map(|id| format!("https://images.nasa.gov/details/{id}")),
                    provider: "nasa".into(),
                });
            }
        }
        return Ok(results);
    }

    if provider.eq_ignore_ascii_case("openverse") {
        let url = format!(
            "https://api.openverse.org/v1/images/?q={encoded}&page_size={limit}"
        );
        let mut req = FetchRequest::get(url);
        req.headers.push(("Accept".into(), "application/json".into()));
        req.headers.push(("User-Agent".into(), api_ua.into()));
        let resp = http.fetch(&req, profile, cookies, &[]).await?;
        if resp.status >= 400 {
            return Err(NeroError::Network(format!(
                "Openverse API returned HTTP {} (possibly rate-limited or behind access gate; try provider='wikimedia' or 'nasa')",
                resp.status
            )));
        }
        let val: serde_json::Value = serde_json::from_slice(&resp.body)
            .map_err(|e| NeroError::Serialization(format!("openverse json: {e}")))?;
        let mut results = Vec::new();
        if let Some(arr) = val.get("results").and_then(|v| v.as_array()) {
            for item in arr {
                let Some(img_url) = item.get("url").and_then(|v| v.as_str()) else {
                    continue;
                };
                results.push(ImageSearchResult {
                    title: item
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Untitled")
                        .to_string(),
                    image_url: img_url.to_string(),
                    thumb_url: item
                        .get("thumbnail")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    width: item.get("width").and_then(|v| v.as_u64()).map(|n| n as u32),
                    height: item.get("height").and_then(|v| v.as_u64()).map(|n| n as u32),
                    mime_type: item
                        .get("filetype")
                        .and_then(|v| v.as_str())
                        .map(|f| format!("image/{f}")),
                    source_page: item
                        .get("foreign_landing_url")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    provider: "openverse".into(),
                });
            }
        }
        return Ok(results);
    }

    // Default: Wikimedia Commons API (honest descriptive User-Agent per Wikimedia Robot Policy,
    // over-fetches slightly to filter strictly to image/* MIME types, sorted by official search rank).
    let fetch_limit = (limit * 2).min(40);
    let url = format!(
        "https://commons.wikimedia.org/w/api.php?action=query&generator=search&gsrnamespace=6&gsrsearch={encoded}&gsrlimit={fetch_limit}&prop=imageinfo&iiprop=url%7Csize%7Cmime&iiurlwidth=640&format=json"
    );
    let mut req = FetchRequest::get(url);
    req.headers.push(("Accept".into(), "application/json".into()));
    req.headers.push(("User-Agent".into(), api_ua.into()));
    let resp = http.fetch(&req, profile, cookies, &[]).await?;
    if resp.status >= 400 {
        return Err(NeroError::Network(format!(
            "Wikimedia Commons API returned HTTP {}",
            resp.status
        )));
    }
    let val: serde_json::Value = serde_json::from_slice(&resp.body)
        .map_err(|e| NeroError::Serialization(format!("wikimedia json: {e}")))?;

    let mut ranked: Vec<(u64, ImageSearchResult)> = Vec::new();
    if let Some(pages) = val
        .pointer("/query/pages")
        .and_then(|v| v.as_object())
    {
        for (_pid, page) in pages {
            let rank = page
                .get("index")
                .and_then(|v| v.as_u64())
                .unwrap_or(u64::MAX);
            let title = page
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim_start_matches("File:")
                .to_string();
            let Some(info) = page
                .get("imageinfo")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
            else {
                continue;
            };
            let mime = info.get("mime").and_then(|v| v.as_str()).unwrap_or("");
            // Exclude non-image namespace-6 files (PDFs, DjVu, videos, audio) for high search precision
            if !mime.is_empty() && !mime.starts_with("image/") {
                continue;
            }
            let Some(img_url) = info.get("url").and_then(|v| v.as_str()) else {
                continue;
            };
            ranked.push((
                rank,
                ImageSearchResult {
                    title,
                    image_url: img_url.to_string(),
                    thumb_url: info
                        .get("thumburl")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    width: info.get("width").and_then(|v| v.as_u64()).map(|n| n as u32),
                    height: info.get("height").and_then(|v| v.as_u64()).map(|n| n as u32),
                    mime_type: if mime.is_empty() { None } else { Some(mime.to_string()) },
                    source_page: info
                        .get("descriptionurl")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    provider: "wikimedia".into(),
                },
            ));
        }
    }

    ranked.sort_by_key(|(rank, _)| *rank);
    Ok(ranked.into_iter().take(limit).map(|(_, r)| r).collect())
}

/// Zero-decode pure-Rust image header parser supporting PNG, JPEG, GIF, WebP, BMP, and SVG.
/// Reads exact `(width, height)` & MIME type in microseconds with 0 bytes of pixel allocation.
pub fn inspect_image_header(bytes: &[u8], fallback_mime: Option<&str>) -> ImageMetadata {
    let byte_len = bytes.len();

    // PNG
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return ImageMetadata {
            format: "png".into(),
            mime_type: "image/png".into(),
            width: Some(w),
            height: Some(h),
            byte_len,
        };
    }

    // GIF
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return ImageMetadata {
            format: "gif".into(),
            mime_type: "image/gif".into(),
            width: Some(w),
            height: Some(h),
            byte_len,
        };
    }

    // BMP
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        return ImageMetadata {
            format: "bmp".into(),
            mime_type: "image/bmp".into(),
            width: Some(w),
            height: Some(h),
            byte_len,
        };
    }

    // WebP (RIFF....WEBP)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let (w, h) = parse_webp_dims(bytes);
        return ImageMetadata {
            format: "webp".into(),
            mime_type: "image/webp".into(),
            width: w,
            height: h,
            byte_len,
        };
    }

    // JPEG (SOI FF D8 -> scan SOF markers)
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let (w, h) = parse_jpeg_dims(bytes);
        return ImageMetadata {
            format: "jpeg".into(),
            mime_type: "image/jpeg".into(),
            width: w,
            height: h,
            byte_len,
        };
    }

    // SVG text detection
    let head = std::str::from_utf8(&bytes[..bytes.len().min(512)]).unwrap_or("");
    if head.contains("<svg") {
        return ImageMetadata {
            format: "svg".into(),
            mime_type: "image/svg+xml".into(),
            width: None,
            height: None,
            byte_len,
        };
    }

    let mime = fallback_mime
        .and_then(|m| m.split(';').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "application/octet-stream".into());

    ImageMetadata {
        format: mime
            .strip_prefix("image/")
            .unwrap_or("binary")
            .to_string(),
        mime_type: mime,
        width: None,
        height: None,
        byte_len,
    }
}

fn parse_jpeg_dims(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    let mut i = 2usize;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
        if matches!(
            marker,
            0xC0 | 0xC1 | 0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF
        ) {
            if i + 7 <= bytes.len() {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return (Some(w), Some(h));
            }
            break;
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 {
            break;
        }
        i += seg_len;
    }
    (None, None)
}

fn parse_webp_dims(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    let chunk = &bytes[12..16];
    if chunk == b"VP8X" && bytes.len() >= 30 {
        let w = 1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
        let h = 1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
        return (Some(w), Some(h));
    }
    if chunk == b"VP8 " && bytes.len() >= 30 {
        let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
        let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
        return (Some(w), Some(h));
    }
    if chunk == b"VP8L" && bytes.len() >= 25 {
        let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
        let w = (bits & 0x3FFF) + 1;
        let h = ((bits >> 14) & 0x3FFF) + 1;
        return (Some(w), Some(h));
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_png_and_gif_headers_zero_decode() {
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&1920u32.to_be_bytes());
        png[20..24].copy_from_slice(&1080u32.to_be_bytes());
        let m = inspect_image_header(&png, None);
        assert_eq!(m.format, "png");
        assert_eq!(m.width, Some(1920));
        assert_eq!(m.height, Some(1080));

        let gif = b"GIF89a\x40\x01\xf0\x00";
        let gm = inspect_image_header(gif, None);
        assert_eq!(gm.format, "gif");
        assert_eq!(gm.width, Some(320));
        assert_eq!(gm.height, Some(240));
    }

    #[test]
    fn bounded_cache_evicts_strictly_within_cap() {
        let cache = BoundedImageCache::new(1024, 512);
        for i in 0..10 {
            let meta = ImageMetadata {
                format: "png".into(),
                mime_type: "image/png".into(),
                width: Some(10),
                height: Some(10),
                byte_len: 300,
            };
            cache.insert(format!("https://img/{i}.png"), Bytes::from(vec![1u8; 300]), meta);
        }
        let (count, bytes, cap) = cache.stats();
        assert!(bytes <= cap, "cache bytes {bytes} exceeded cap {cap}");
        assert!(count <= 3);
    }
}
