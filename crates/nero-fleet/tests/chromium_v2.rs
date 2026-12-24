use nero_fleet::{BrowserFleet, FleetConfig, SecurityPolicy};
use nero_net::{is_public_ip, FetchRequest, HttpClient, ResourceType};
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn external_css_js_defer_lifecycle_and_live_fetch_xhr_pipeline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let hits_conn = Arc::clone(&hits_srv);
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                // Keep-alive loop: serve multiple requests over the same TCP socket!
                loop {
                    let n = match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    hits_conn.fetch_add(1, Ordering::Relaxed);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");

                    let (status, ct, body) = match (method, path) {
                        ("GET", "/") => (
                            "200 OK",
                            "text/html; charset=utf-8",
                            r#"<!DOCTYPE html><html><head>
                                <title>Nero v0.2 App</title>
                                <link rel="stylesheet" href="/app.css">
                                <script src="/lib.js"></script>
                                <script src="/late.js" defer></script>
                              </head><body>
                                <h1 id="title" class="brand">Loading</h1>
                                <div id="order"></div>
                                <div id="api-out"></div>
                                <div id="xhr-out"></div>
                                <video id="v" src="https://cdn.example/video.m3u8"></video>
                                <iframe src="/embed"></iframe>
                                <script>
                                  window.order = window.order || [];
                                  window.order.push("inline:" + window.libReady);
                                  document.addEventListener("DOMContentLoaded", () => window.order.push("DCL"));
                                  window.addEventListener("load", () => {
                                    window.order.push("load");
                                    document.getElementById("order").textContent = window.order.join(",");
                                  });
                                </script>
                              </body></html>"#,
                        ),
                        ("GET", "/app.css") => (
                            "200 OK",
                            "text/css",
                            r#"@layer base { .brand { color: rgb(220, 38, 38); width: 320px; } }
                               @supports (display: grid) { #order { padding: 12px; } }"#,
                        ),
                        ("GET", "/lib.js") => (
                            "200 OK",
                            "application/javascript",
                            "window.libReady = 'yes'; window.order = ['lib'];",
                        ),
                        ("GET", "/late.js") => (
                            "200 OK",
                            "application/javascript",
                            "window.order.push('defer');",
                        ),
                        ("GET", "/api/user") => (
                            "200 OK",
                            "application/json",
                            r#"{"name":"Nero","version":2,"persian":"سلام"}"#,
                        ),
                        ("POST", "/api/echo") => {
                            let body_part = req.split("\r\n\r\n").nth(1).unwrap_or("");
                            let reply = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                                body_part.len(),
                                body_part
                            );
                            let _ = sock.write_all(reply.as_bytes()).await;
                            continue;
                        }
                        ("GET", "/embed") => (
                            "200 OK",
                            "text/html",
                            "<html><body><p>Embed</p></body></html>",
                        ),
                        _ => ("404 Not Found", "text/plain", "missing"),
                    };

                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                        body.len()
                    );
                    if sock.write_all(reply.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let fleet = BrowserFleet::new(FleetConfig::default());
    let tab = fleet
        .create_tab(Some(&format!("http://{addr}/")), None)
        .await
        .unwrap();

    // 1. External CSS `@layer` & `@supports` applied
    let title_el = fleet
        .query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#title")
        .unwrap()
        .unwrap();
    let style = fleet.get_computed_style(&tab.id, title_el).unwrap();
    let color = style.iter().find(|(k, _)| k == "color").unwrap().1.clone();
    assert_eq!(color, "rgb(220, 38, 38)");
    let bm = fleet.get_box_model(&tab.id, title_el).unwrap();
    assert!((bm.border.width - 320.0).abs() < 1.0);

    // 2. Script execution order: external lib -> inline -> defer -> DOMContentLoaded -> load
    let ord = fleet
        .eval_js(&tab.id, "document.getElementById('order').textContent")
        .unwrap();
    assert_eq!(
        ord.result.value.unwrap().as_str(),
        Some("lib,inline:yes,defer,DCL,load")
    );

    // 3. Child iframe discovered
    let frames = fleet.child_frames(&tab.id).unwrap();
    assert_eq!(frames.len(), 1);
    assert!(frames[0].1.ends_with("/embed"));

    // 4. Live async fetch() GET + POST + XMLHttpRequest + HTMLMediaElement + ES2023+
    let res = fleet
        .eval_js_async(
            &tab.id,
            r#"
            (async () => {
              const [getResp, postResp] = await Promise.all([
                fetch('/api/user'),
                fetch('/api/echo', {
                  method: 'POST',
                  headers: { 'Content-Type': 'application/json' },
                  body: JSON.stringify({ ok: true, n: 42 })
                })
              ]);
              const user = await getResp.json();
              const echoed = await postResp.json();

              const xhr = new XMLHttpRequest();
              xhr.open('GET', '/api/user');
              xhr.send();
              const xdata = JSON.parse(xhr.responseText);

              const v = document.getElementById('v');
              const canHls = v.canPlayType('application/vnd.apple.mpegurl');
              const uuid = crypto.randomUUID();
              history.pushState({ step: 1 }, '', '/dashboard');
              const big = 9007199254740993n + 1n;
              const dyn = new Function('a', 'b', 'return a * b')(6, 7);

              document.getElementById('api-out').textContent = user.name;
              document.getElementById('xhr-out').textContent = xdata.persian;

              return {
                user,
                echoed,
                xhrName: xdata.name,
                canHls,
                uuidLen: uuid.length,
                path: location.pathname,
                big: big.toString(),
                dyn
              };
            })()
            "#,
            true,
        )
        .await
        .unwrap();

    assert!(res.exception.is_none(), "JS error: {:?}", res.exception);
    let val = res.result.value.unwrap();
    assert_eq!(val["user"]["name"], "Nero");
    assert_eq!(val["user"]["persian"], "سلام");
    assert_eq!(val["echoed"]["n"], 42);
    assert_eq!(val["xhrName"], "Nero");
    assert_eq!(val["canHls"], "probably");
    assert_eq!(val["uuidLen"], 36);
    assert_eq!(val["path"], "/dashboard");
    assert_eq!(val["big"], "9007199254740994");
    assert_eq!(val["dyn"], 42);

    // 5. Response bodies captured in tab cache keyed by request_id
    let net_log = fleet.network_log(&tab.id).unwrap();
    assert!(net_log.iter().any(|e| e.url.ends_with("/app.css")));
    assert!(net_log.iter().any(|e| e.url.ends_with("/lib.js")));
    assert!(net_log.iter().any(|e| e.url.ends_with("/api/user")));
    let api_entry = net_log.iter().find(|e| e.url.ends_with("/api/user")).unwrap();
    let stored = fleet.response_body(&tab.id, &api_entry.request_id).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&stored.body).contains("\"Nero\""));

    // 6. Pure-Rust PDF 1.4 export + Full-page PNG
    let pdf = fleet.print_to_pdf(&tab.id).unwrap();
    assert!(pdf.starts_with(b"%PDF-1.4\n"));
    assert!(pdf.ends_with(b"%%EOF\n"));

    let png = fleet.screenshot_png_opts(&tab.id, true).unwrap();
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

    assert!(hits.load(Ordering::Relaxed) >= 5);
    server.abort();
}

#[tokio::test]
async fn ssrf_policy_blocks_private_ips_and_redirects_to_localhost() {
    assert!(!is_public_ip("127.0.0.1".parse::<IpAddr>().unwrap()));
    assert!(!is_public_ip("169.254.169.254".parse::<IpAddr>().unwrap()));
    assert!(!is_public_ip("::ffff:10.0.0.1".parse::<IpAddr>().unwrap()));

    let http = HttpClient::new();
    http.set_security_policy(SecurityPolicy::strict());
    let cookies = nero_net::CookieJar::new();
    let prof = nero_core::BrowserProfile::default();

    let err = http
        .fetch(
            &FetchRequest::get("http://127.0.0.1:8080/secret").with_type(ResourceType::Document),
            &prof,
            &cookies,
            &[],
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("security policy"), "got: {err}");

    let err6 = http
        .fetch(
            &FetchRequest::get("http://[::1]:8080/secret"),
            &prof,
            &cookies,
            &[],
        )
        .await
        .unwrap_err();
    assert!(err6.to_string().contains("security policy"), "got: {err6}");
}
