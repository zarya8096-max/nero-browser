use base64::Engine;
use nero_core::{NeroError, Result};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_socks::tcp::Socks5Stream;
use url::Url;

#[derive(Debug, Clone)]
pub enum ProxyScheme {
    Http,
    Socks5,
}

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub auth_basic: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxyConfig {
    pub fn parse(raw: &str) -> Result<Self> {
        let url = Url::parse(raw.trim())
            .map_err(|e| NeroError::InvalidUrl(format!("invalid proxy url {raw}: {e}")))?;
        let scheme = match url.scheme() {
            "http" | "https" => ProxyScheme::Http,
            "socks5" | "socks5h" => ProxyScheme::Socks5,
            other => {
                return Err(NeroError::InvalidUrl(format!(
                    "unsupported proxy scheme: {other}"
                )));
            }
        };
        let host = url
            .host_str()
            .ok_or_else(|| NeroError::InvalidUrl("proxy missing host".into()))?
            .to_string();
        let port = url.port_or_known_default().unwrap_or(match scheme {
            ProxyScheme::Http => 8080,
            ProxyScheme::Socks5 => 1080,
        });
        let username = if url.username().is_empty() {
            None
        } else {
            Some(url.username().to_string())
        };
        let password = url.password().map(|p| p.to_string());
        let auth_basic = username.as_ref().map(|u| {
            let pair = format!("{u}:{}", password.as_deref().unwrap_or(""));
            base64::engine::general_purpose::STANDARD.encode(pair.as_bytes())
        });
        Ok(Self {
            scheme,
            host,
            port,
            auth_basic,
            username,
            password,
        })
    }

    /// Establishes a TCP tunnel through the proxy to `target_host:target_port`.
    pub async fn connect_tunnel(
        &self,
        target_host: &str,
        target_port: u16,
        timeout: Duration,
    ) -> Result<TcpStream> {
        let proxy_addr = format!("{}:{}", self.host, self.port);
        match self.scheme {
            ProxyScheme::Socks5 => {
                let fut = async {
                    let s = if let (Some(u), Some(p)) = (&self.username, &self.password) {
                        Socks5Stream::connect_with_password(
                            proxy_addr.as_str(),
                            (target_host, target_port),
                            u,
                            p,
                        )
                        .await
                        .map_err(|e| NeroError::Network(format!("socks5 connect: {e}")))?
                    } else {
                        Socks5Stream::connect(proxy_addr.as_str(), (target_host, target_port))
                            .await
                            .map_err(|e| NeroError::Network(format!("socks5 connect: {e}")))?
                    };
                    Ok::<TcpStream, NeroError>(s.into_inner())
                };
                tokio::time::timeout(timeout, fut)
                    .await
                    .map_err(|_| NeroError::Network("socks5 proxy connect timed out".into()))?
            }
            ProxyScheme::Http => {
                let fut = async {
                    let mut stream = TcpStream::connect(&proxy_addr)
                        .await
                        .map_err(|e| NeroError::Network(format!("http proxy connect: {e}")))?;
                    let mut req = format!(
                        "CONNECT {target_host}:{target_port} HTTP/1.1\r\nHost: {target_host}:{target_port}\r\nProxy-Connection: keep-alive\r\n"
                    );
                    if let Some(auth) = &self.auth_basic {
                        req.push_str(&format!("Proxy-Authorization: Basic {auth}\r\n"));
                    }
                    req.push_str("\r\n");
                    stream
                        .write_all(req.as_bytes())
                        .await
                        .map_err(|e| NeroError::Network(format!("proxy CONNECT write: {e}")))?;
                    let mut buf = Vec::with_capacity(512);
                    let mut tmp = [0u8; 256];
                    loop {
                        let n = stream
                            .read(&mut tmp)
                            .await
                            .map_err(|e| NeroError::Network(format!("proxy CONNECT read: {e}")))?;
                        if n == 0 {
                            return Err(NeroError::Network("proxy closed during CONNECT".into()));
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 8192 {
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&buf);
                    let status_line = head.lines().next().unwrap_or("");
                    if !status_line.contains(" 200") {
                        return Err(NeroError::Network(format!(
                            "proxy CONNECT rejected: {status_line}"
                        )));
                    }
                    Ok(stream)
                };
                tokio::time::timeout(timeout, fut)
                    .await
                    .map_err(|_| NeroError::Network("http proxy CONNECT timed out".into()))?
            }
        }
    }
}
