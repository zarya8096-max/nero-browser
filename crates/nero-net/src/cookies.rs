use chrono::Utc;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use url::Url;

/// Chromium CDP-compatible RFC 6265 Cookie.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: String,
}

#[derive(Debug, Default)]
pub struct CookieJar {
    cookies: RwLock<Vec<Cookie>>,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_cookie(&self, cookie: Cookie) {
        let mut guard = self.cookies.write();
        guard.retain(|c| {
            !(c.name == cookie.name
                && c.domain.eq_ignore_ascii_case(&cookie.domain)
                && c.path == cookie.path)
        });
        if let Some(exp) = cookie.expires {
            if exp <= Utc::now().timestamp() {
                return;
            }
        }
        guard.push(cookie);
    }

    pub fn parse_set_cookie(&self, url: &Url, header: &str) {
        let mut parts = header.split(';');
        let Some(first) = parts.next() else { return };
        let Some((name, value)) = first.split_once('=') else { return };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let value = value.trim().to_string();
        let default_domain = url.host_str().unwrap_or("").to_ascii_lowercase();
        let mut domain = default_domain;
        let mut path = default_path(url.path());
        let mut expires = None;
        let mut has_max_age = false;
        let mut http_only = false;
        let mut secure = false;
        let mut domain_is_explicit_empty = true;
        let mut same_site = "Lax".to_string();

        for attr in parts {
            let a = attr.trim();
            if a.is_empty() {
                continue;
            }
            if let Some((k, v)) = a.split_once('=') {
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim();
                match k.as_str() {
                    "domain" => {
                        domain_is_explicit_empty = false;
                        domain = v.trim_start_matches('.').to_ascii_lowercase();
                    }
                    "path" => {
                        if v.starts_with('/') {
                            path = v.to_string();
                        }
                    }
                    "max-age" => {
                        if let Ok(secs) = v.parse::<i64>() {
                            has_max_age = true;
                            expires = Some(Utc::now().timestamp() + secs);
                        }
                    }
                    "expires" => {
                        if !has_max_age {
                            if let Some(ts) = parse_http_date(v) {
                                expires = Some(ts);
                            }
                        }
                    }
                    "samesite" => {
                        same_site = match v.to_ascii_lowercase().as_str() {
                            "strict" => "Strict".into(),
                            "none" => "None".into(),
                            _ => "Lax".into(),
                        };
                    }
                    _ => {}
                }
            } else {
                match a.to_ascii_lowercase().as_str() {
                    "httponly" => http_only = true,
                    "secure" => secure = true,
                    _ => {}
                }
            }
        }

        // RFC 6265bis cookie prefix enforcement (`__Secure-`, `__Host-`)
        let is_https = url.scheme().eq_ignore_ascii_case("https");
        if name.starts_with("__Secure-") && (!is_https || !secure) {
            return;
        }
        if name.starts_with("__Host-") && (!is_https || !secure || !domain_is_explicit_empty || path != "/") {
            return;
        }

        self.set_cookie(Cookie {
            name: name.to_string(),
            value,
            domain,
            path,
            expires,
            http_only,
            secure,
            same_site,
        });
    }

    pub fn cookie_header_for(&self, url: &Url, include_http_only: bool) -> String {
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        let path = url.path();
        let is_https = url.scheme() == "https";
        let now = Utc::now().timestamp();

        let guard = self.cookies.read();
        let mut pairs = Vec::new();
        for c in guard.iter() {
            if let Some(exp) = c.expires {
                if exp <= now {
                    continue;
                }
            }
            if c.secure && !is_https {
                continue;
            }
            if c.http_only && !include_http_only {
                continue;
            }
            if domain_matches(&host, &c.domain) && path_matches(path, &c.path) {
                pairs.push(format!("{}={}", c.name, c.value));
            }
        }
        pairs.join("; ")
    }

    pub fn list(&self, filter_urls: Option<&[String]>) -> Vec<Cookie> {
        let guard = self.cookies.read();
        let Some(urls) = filter_urls else {
            return guard.clone();
        };
        if urls.is_empty() {
            return guard.clone();
        }
        let parsed: Vec<Url> = urls.iter().filter_map(|u| Url::parse(u).ok()).collect();
        guard
            .iter()
            .filter(|c| {
                parsed.iter().any(|u| {
                    let h = u.host_str().unwrap_or("").to_ascii_lowercase();
                    domain_matches(&h, &c.domain) && path_matches(u.path(), &c.path)
                })
            })
            .cloned()
            .collect()
    }

    pub fn delete(&self, name: &str, domain: Option<&str>) {
        let mut guard = self.cookies.write();
        guard.retain(|c| {
            !(c.name == name
                && domain
                    .map(|d| c.domain.eq_ignore_ascii_case(d))
                    .unwrap_or(true))
        });
    }

    pub fn clear(&self) {
        self.cookies.write().clear();
    }

    /// Exports non-expired cookies (for `--profile-dir` persistence).
    pub fn export_all(&self) -> Vec<Cookie> {
        let now = Utc::now().timestamp();
        self.cookies
            .read()
            .iter()
            .filter(|c| c.expires.map(|e| e > now).unwrap_or(true))
            .cloned()
            .collect()
    }

    /// Imports persisted cookies (skipping expired entries).
    pub fn import_all(&self, cookies: Vec<Cookie>) {
        for c in cookies {
            self.set_cookie(c);
        }
    }
}

fn path_matches(req_path: &str, cookie_path: &str) -> bool {
    let req_p = if req_path.is_empty() { "/" } else { req_path };
    if req_p == cookie_path {
        return true;
    }
    if req_p.starts_with(cookie_path) {
        return cookie_path.ends_with('/') || req_p.as_bytes().get(cookie_path.len()) == Some(&b'/');
    }
    false
}

fn parse_http_date(raw: &str) -> Option<i64> {
    let mut s = raw.trim().to_string();
    if s.ends_with("GMT") || s.ends_with("UTC") {
        s.truncate(s.len() - 3);
        s.push_str("+0000");
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(&s) {
        return Some(dt.timestamp());
    }
    // Support Netscape dashed format like "Thu, 01-Jan-1970 00:00:00 +0000"
    let normalized = s.replace('-', " ");
    chrono::DateTime::parse_from_rfc2822(&normalized)
        .ok()
        .map(|dt| dt.timestamp())
}

fn domain_matches(host: &str, cookie_domain: &str) -> bool {
    if host == cookie_domain {
        return true;
    }
    host.ends_with(&format!(".{cookie_domain}"))
}

fn default_path(path: &str) -> String {
    if !path.starts_with('/') {
        return "/".into();
    }
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(idx) => path[..idx].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6265_expires_deletion_and_path_boundaries() {
        let jar = CookieJar::new();
        let u_app = Url::parse("https://example.com/app/home").unwrap();
        let u_apple = Url::parse("https://example.com/apple").unwrap();

        jar.parse_set_cookie(&u_app, "sid=abc; Path=/app");
        assert_eq!(jar.cookie_header_for(&u_app, true), "sid=abc");
        assert_eq!(jar.cookie_header_for(&u_apple, true), "");

        // Past Expires deletes existing cookie
        jar.parse_set_cookie(&u_app, "sid=; Path=/app; Expires=Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(jar.cookie_header_for(&u_app, true), "");

        // Netscape dashed Expires + Max-Age precedence
        jar.parse_set_cookie(
            &u_app,
            "keep=1; Path=/app; Expires=Thu, 01-Jan-1970 00:00:00 GMT; Max-Age=3600",
        );
        assert_eq!(jar.cookie_header_for(&u_app, true), "keep=1");

        // RFC 6265bis __Secure- and __Host- enforcement
        let u_http = Url::parse("http://example.com/").unwrap();
        let u_root = Url::parse("https://example.com/").unwrap();
        jar.parse_set_cookie(&u_http, "__Secure-a=1; Secure");
        jar.parse_set_cookie(&u_root, "__Secure-b=1"); // missing Secure
        jar.parse_set_cookie(&u_root, "__Host-c=1; Secure; Path=/app"); // non-root path
        jar.parse_set_cookie(&u_root, "__Host-d=1; Secure; Domain=example.com; Path=/"); // explicit Domain
        jar.parse_set_cookie(&u_root, "__Host-ok=yes; Secure; Path=/");
        let hdr = jar.cookie_header_for(&u_root, true);
        assert_eq!(hdr, "__Host-ok=yes");
    }
}
