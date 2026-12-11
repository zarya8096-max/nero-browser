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
        let mut http_only = false;
        let mut secure = false;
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
                        domain = v.trim_start_matches('.').to_ascii_lowercase();
                    }
                    "path" => {
                        if v.starts_with('/') {
                            path = v.to_string();
                        }
                    }
                    "max-age" => {
                        if let Ok(secs) = v.parse::<i64>() {
                            expires = Some(Utc::now().timestamp() + secs);
                        }
                    }
                    "samesite" => {
                        same_site = v.to_string();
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
            if domain_matches(&host, &c.domain) && path.starts_with(&c.path) {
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
                    domain_matches(&h, &c.domain) && u.path().starts_with(&c.path)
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
