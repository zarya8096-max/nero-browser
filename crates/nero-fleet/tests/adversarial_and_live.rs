use nero_ax::SnapshotMode;
use nero_fleet::{BrowserFleet, FleetConfig, TabPayload};
use nero_net::client::RuleAction;
use nero_net::ResourceRule;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[test]
fn tab_payload_enum_stays_compact_for_frozen_density() {
    assert!(
        std::mem::size_of::<TabPayload>() <= 64,
        "TabPayload regressed in size: {} bytes (expected <= 64)",
        std::mem::size_of::<TabPayload>()
    );
}

#[tokio::test]
async fn persian_unicode_emoji_and_entity_truncation_never_panic() {
    let fleet = BrowserFleet::new(FleetConfig::default());

    // Previously triggered UTF-8 char-boundary panics in entities.rs, render.rs, and tab.rs!
    let persian_html = r#"<!DOCTYPE html>
    <html lang="fa" dir="rtl">
    <head>
      <title>مرورگر فوق‌سبک نرو & و هوش مصنوعی 🚀 — خبرنامه فناوری</title>
      <meta name="author" content="تیم نرو">
    </head>
    <body>
      <nav><a href="/">خانه</a></nav>
      <article>
        <h1>معماری مرورگر فوق‌سبک برای هزاران تب همزمان 🚀🔥✨ و پردازش بسیار سریع مقالات فارسی</h1>
        <p>این متن شامل کاراکتر & بدون سمی‌کالن میان حروف فارسی طولانی است که نباید باعث کرش شود، و همچنین نیم&zwnj;فاصله را دقیق دیکد می&zwnj;کند.</p>
        <p>دومین پاراگراف برای اطمینان از امتیازدهی خوانایی فارسی، همراه با ایموجی‌های ۴ بایتی 🚀🔥🧠⚡ که هنگام کوتاه‌سازی نباید وسط بایت بریده شوند.</p>
        <button>دکمه‌ای با برچسب بسیار بسیار طولانی فارسی برای تست کوتاه‌سازی امن در رندر PNG و SVG بدون کرش 🚀🔥⚡</button>
      </article>
    </body>
    </html>"#;

    let tab = fleet
        .create_tab_with_html("https://fa.nero.local/article", persian_html, None, false)
        .unwrap();

    // 1. Markdown snapshot truncated right across multi-byte UTF-8 Persian/emoji characters
    let md_snap = fleet
        .snapshot(&tab.id, SnapshotMode::Markdown, 37)
        .unwrap();
    assert!(md_snap.text.chars().count() <= 37);

    // 2. Article extraction preserves Persian text + decoded ZWNJ
    let art = fleet.read_article(&tab.id).unwrap();
    assert!(art.plain_text.contains("نیم\u{200C}فاصله"));
    assert!(art.plain_text.contains("می\u{200C}کند"));

    // 3. PNG & SVG rendering with >96-byte Persian button label never panics
    let png = fleet.screenshot_png(&tab.id).unwrap();
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
    let svg = fleet.screenshot_svg(&tab.id).unwrap();
    assert!(svg.starts_with("<svg"));
}

#[tokio::test]
async fn deeply_nested_and_malformed_html_never_overflows_stack() {
    let fleet = BrowserFleet::new(FleetConfig::default());

    // 450 nested <div>s + malformed markup
    let mut nasty = String::from("<!DOCTYPE html><html><body><<<>>> <> </> <!-- unclosed");
    nasty.push_str("-->");
    for _ in 0..450 {
        nasty.push_str("<div class=\"n\">");
    }
    nasty.push_str("<p>Deep leaf</p>");
    for _ in 0..450 {
        nasty.push_str("</div>");
    }
    nasty.push_str("<script>unclosed script without end tag");

    let tab = fleet
        .create_tab_with_html("https://fuzz.nero.local", &nasty, None, false)
        .unwrap();

    // Exercise every recursive subsystem: DOM serialize, CSS cascade, Layout, AXTree, Reader, CDP DOM, LZ4 freeze/thaw
    let _ = fleet.snapshot(&tab.id, SnapshotMode::Compact, 4096).unwrap();
    let _ = fleet.read_article(&tab.id).unwrap();
    let _ = fleet.describe_dom_tree(&tab.id, -1).unwrap();
    let _ = fleet.screenshot_svg(&tab.id).unwrap();
    fleet.freeze_tab(&tab.id).unwrap();
    fleet.thaw_tab(&tab.id).unwrap();
}

#[tokio::test]
async fn hostile_javascript_is_safely_sandboxed() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let tab = fleet
        .create_tab_with_html("https://js.nero.local", "<html><body><div id='x'>ok</div></body></html>", None, false)
        .unwrap();

    // 1. Infinite recursion must return RangeError, never overflow Rust stack
    let rec = fleet
        .eval_js(&tab.id, "function boom() { return boom(); } boom();")
        .unwrap();
    assert!(
        rec.exception
            .as_deref()
            .unwrap_or("")
            .contains("Maximum call stack"),
        "expected stack guard error, got: {:?}",
        rec.exception
    );

    // 2. Infinite loop must hit step budget cleanly
    let inf = fleet.eval_js(&tab.id, "while (true) {}").unwrap();
    assert!(
        inf.exception
            .as_deref()
            .unwrap_or("")
            .contains("step budget"),
        "expected step budget error, got: {:?}",
        inf.exception
    );

    // 3. typeof undeclared + try/catch recovery
    let safe = fleet
        .eval_js(
            &tab.id,
            r#"
            let caught = false;
            try { JSON.parse("{invalid"); } catch (e) { caught = true; }
            JSON.stringify({ t: typeof neverDefinedXyz, caught });
            "#,
        )
        .unwrap();
    assert!(safe.exception.is_none());
    let s = safe.result.value.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(s.as_str().unwrap()).unwrap();
    assert_eq!(parsed, serde_json::json!({ "t": "undefined", "caught": true }));
}

#[tokio::test]
async fn css_media_queries_rgb_colors_and_invalid_selectors() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let html = r#"<html><head><style>
        #box { color: rgb(10, 20, 30); background-color: rgba(255, 0, 128, 0.5); }
        @media (max-width: 500px) { #box { display: none; } }
    </style></head><body><div id="box">Hello</div></body></html>"#;

    let tab = fleet
        .create_tab_with_html("https://css.nero.local", html, None, false)
        .unwrap();

    let node = fleet
        .query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#box")
        .unwrap()
        .unwrap();

    // Desktop viewport (1280px): visible with parsed rgb() color
    let desktop_style = fleet.get_computed_style(&tab.id, node).unwrap();
    let color = desktop_style.iter().find(|(k, _)| k == "color").map(|(_, v)| v.as_str());
    let display = desktop_style.iter().find(|(k, _)| k == "display").map(|(_, v)| v.as_str());
    assert_eq!(color, Some("rgb(10, 20, 30)"));
    assert_eq!(display, Some("block"));

    // Emulate mobile viewport (390px): @media (max-width: 500px) triggers display: none!
    fleet.set_device_metrics(&tab.id, 390, 844, 3.0, true).unwrap();
    let mobile_style = fleet.get_computed_style(&tab.id, node).unwrap();
    let mobile_display = mobile_style.iter().find(|(k, _)| k == "display").map(|(_, v)| v.as_str());
    assert_eq!(mobile_display, Some("none"));

    // Invalid CSS selectors must return clean Err, never panic
    for bad in ["", "[unclosed", ":not(", "div > > span"] {
        assert!(
            fleet
                .query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, bad)
                .is_err(),
            "selector `{bad}` should error cleanly"
        );
    }
}

#[tokio::test]
async fn live_tcp_http_redirects_cookies_gzip_chunked_dedup_and_images() {
    // Spawn a real local TCP HTTP/1.1 test server covering redirects, cookies, gzip, chunked, and PNG
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        // Real valid gzip bytes for: "<html><head><title>Gzipped</title></head><body><p>Compressed OK</p></body></html>"
        // Let's serve a valid gzip payload using our verified test vector ("hello nero browser")
        let gz_hello: &[u8] = &[
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xcb, 0x48, 0xcd, 0xc9,
            0xc9, 0x57, 0xc8, 0x4b, 0x2d, 0xca, 0x57, 0x48, 0x2a, 0xca, 0x2f, 0x2f, 0x4e, 0x2d,
            0x02, 0x00, 0x0b, 0xd8, 0x3b, 0x2d, 0x12, 0x00, 0x00, 0x00,
        ];
        // Valid 1x1 PNG
        let png_1x1: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x04, 0x00, 0x00,
            0x00, 0xb5, 0x1c, 0x0c, 0x02, 0x00, 0x00, 0x00, 0x0b, 0x49, 0x44, 0x41, 0x54, 0x78,
            0xda, 0x63, 0xfc, 0xff, 0x1f, 0x00, 0x03, 0x03, 0x02, 0x00, 0xee, 0xa7, 0x5b, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];

        for _ in 0..10 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");

            let accept_count = req
                .lines()
                .filter(|l| l.to_ascii_lowercase().starts_with("accept:"))
                .count();
            let has_cookie = req.contains("Cookie: sid=nero42");

            let resp_bytes: Vec<u8> = match path {
                "/login" => b"HTTP/1.1 302 Found\r\nSet-Cookie: sid=nero42; Path=/\r\nLocation: /dashboard\r\nContent-Length: 0\r\n\r\n".to_vec(),
                "/dashboard" => {
                    let body = format!(
                        "<html><head><title>Dash</title></head><body><p id='auth'>{has_cookie}</p><p id='accepts'>{accept_count}</p><img src='/pixel.png' alt='Live Pixel'></body></html>"
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
                        body.len()
                    )
                    .into_bytes()
                }
                "/gzip" => {
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                        gz_hello.len()
                    )
                    .into_bytes();
                    out.extend_from_slice(gz_hello);
                    out
                }
                "/pixel.png" => {
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\r\n",
                        png_1x1.len()
                    )
                    .into_bytes();
                    out.extend_from_slice(png_1x1);
                    out
                }
                _ => b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 42\r\n\r\n<article><h1>OK</h1><p>Body text</p></article>".to_vec(),
            };
            let _ = sock.write_all(&resp_bytes).await;
        }
    });

    let fleet = BrowserFleet::new(FleetConfig::default());

    // 1. Follow 302 redirect, store Set-Cookie, send Cookie on /dashboard, decode Transfer-Encoding: chunked, verify 1 Accept header
    let tab = fleet
        .create_tab(Some(&format!("http://{addr}/login")), None)
        .await
        .unwrap();
    assert_eq!(tab.url, format!("http://{addr}/dashboard"));
    let auth = fleet
        .eval_js(&tab.id, "document.getElementById('auth').textContent + ':' + document.getElementById('accepts').textContent")
        .unwrap();
    assert_eq!(auth.result.value.unwrap().as_str(), Some("true:1"));

    // 2. Verify context cookie isolation (second context must NOT send sid=nero42!)
    let ctx2 = fleet.create_context(None);
    let tab2 = fleet
        .create_tab(Some(&format!("http://{addr}/dashboard")), Some(&ctx2))
        .await
        .unwrap();
    let auth2 = fleet
        .eval_js(&tab2.id, "document.getElementById('auth').textContent")
        .unwrap();
    assert_eq!(auth2.result.value.unwrap().as_str(), Some("false"));

    // 3. Real gzip response over TCP HTTP
    let gz_tab = fleet
        .create_tab(Some(&format!("http://{addr}/gzip")), None)
        .await
        .unwrap();
    let gz_text = fleet.outer_html(&gz_tab.id, nero_dom::NodeId::DOCUMENT).unwrap();
    assert!(gz_text.contains("hello nero browser"));

    // 4. Real PNG image viewed over TCP HTTP + header dimensions + cache hit
    let img = fleet.view_image(Some(&tab.id), "0", true).await.unwrap();
    assert_eq!(img.meta.format, "png");
    assert_eq!(img.meta.width, Some(1));
    assert_eq!(img.meta.height, Some(1));
    assert!(!img.from_cache);

    // 5. Request interception (Block & Mock rules)
    fleet.add_network_rule(ResourceRule {
        url_substring: "/blocked-tracker".into(),
        action: RuleAction::Block,
    });
    fleet.add_network_rule(ResourceRule {
        url_substring: "/mocked".into(),
        action: RuleAction::Mock {
            status: 200,
            content_type: "text/html".into(),
            body: "<html><head><title>Mocked!</title></head><body>Hi</body></html>".into(),
        },
    });
    assert!(fleet
        .create_tab(Some(&format!("http://{addr}/blocked-tracker")), None)
        .await
        .is_err());
    let mocked = fleet
        .create_tab(Some(&format!("http://{addr}/mocked")), None)
        .await
        .unwrap();
    assert_eq!(mocked.title, "Mocked!");

    server_task.abort();
}
