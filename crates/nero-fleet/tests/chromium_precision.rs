use nero_ax::SnapshotMode;
use nero_fleet::{AgentAction, BrowserFleet, FleetConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn css_vars_tailwind_escapes_box_sizing_containing_block_grid_and_sr_only() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let html = r#"<!DOCTYPE html>
    <html>
    <head>
      <style>
        :root { --brand: hsl(210, 90%, 50%); --pad: 20px; }
        body { margin: 0; }
        .w-1\/2 { width: 50%; }
        .card { box-sizing: border-box; width: 200px; padding: var(--pad); color: var(--brand); }
        .content-sized { box-sizing: content-box; width: 200px; padding: 20px; }
        .parent-rel { position: relative; left: 100px; top: 50px; width: 400px; height: 300px; }
        .child-abs { position: absolute; left: 25px; top: 30px; width: 80px; height: 40px; }
        .grid-2 { display: grid; grid-template-columns: repeat(2, 1fr); gap: 10px; width: 410px; }
        .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0, 0, 0, 0); }
      </style>
    </head>
    <body>
      <div id="tw" class="w-1/2">Half</div>
      <div id="bb" class="card">BorderBox</div>
      <div id="cb" class="content-sized">ContentBox</div>
      <div class="parent-rel"><div id="abs" class="child-abs">Abs</div></div>
      <div class="grid-2"><div id="g1">One</div><div id="g2">Two</div></div>
      <table><tr><td id="td1">Cell A</td><td id="td2">Cell B</td></tr></table>
      <button id="sr-btn"><span class="sr-only">Close modal</span></button>
    </body>
    </html>"#;

    let tab = fleet
        .create_tab_with_html("https://precision.nero.local/css", html, None, false)
        .unwrap();

    // 1. Tailwind escaped selector `.w-1\/2` matches class="w-1/2"
    let tw = fleet
        .query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, ".w-1\\/2")
        .unwrap();
    assert!(tw.is_some());

    // 2. box-sizing: border-box (width=200 includes padding) vs content-box (width=200+40=240)
    let bb = fleet.query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#bb").unwrap().unwrap();
    let cb = fleet.query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#cb").unwrap().unwrap();
    let bb_model = fleet.get_box_model(&tab.id, bb).unwrap();
    let cb_model = fleet.get_box_model(&tab.id, cb).unwrap();
    assert!((bb_model.border.width - 200.0).abs() < 1.0);
    assert!((cb_model.border.width - 240.0).abs() < 1.0);

    // 3. CSS custom property --brand with hsl() resolved accurately
    let bb_style = fleet.get_computed_style(&tab.id, bb).unwrap();
    let color = bb_style.iter().find(|(k, _)| k == "color").map(|(_, v)| v.as_str()).unwrap();
    assert!(color.starts_with("rgb(") && color != "rgb(17, 24, 39)");

    // 4. position: absolute child is positioned relative to its positioned ancestor (100+25=125)
    let abs = fleet.query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#abs").unwrap().unwrap();
    let abs_box = fleet.get_box_model(&tab.id, abs).unwrap();
    assert!((abs_box.border.x - 125.0).abs() < 1.0, "expected x=125, got {}", abs_box.border.x);

    // 5. CSS Grid 2-column & Table cells lay out horizontally side-by-side
    let g1 = fleet.query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#g1").unwrap().unwrap();
    let g2 = fleet.query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#g2").unwrap().unwrap();
    let g1b = fleet.get_box_model(&tab.id, g1).unwrap();
    let g2b = fleet.get_box_model(&tab.id, g2).unwrap();
    assert!(g2b.border.x > g1b.border.x + 150.0);

    let td1 = fleet.query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#td1").unwrap().unwrap();
    let td2 = fleet.query_selector(&tab.id, nero_dom::NodeId::DOCUMENT, "#td2").unwrap().unwrap();
    let td1b = fleet.get_box_model(&tab.id, td1).unwrap();
    let td2b = fleet.get_box_model(&tab.id, td2).unwrap();
    assert!(td2b.border.x > td1b.border.x);

    // 6. `.sr-only` text remains accessible in Chromium AXTree for button accessible name
    let snap = fleet.snapshot(&tab.id, SnapshotMode::Interactive, 4096).unwrap();
    assert!(snap.text.contains("Close modal"));
}

#[tokio::test]
async fn html5_form_radio_select_fieldset_disabled_inert_and_aria_describedby() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let html = r#"<!DOCTYPE html>
    <html><body>
      <form id="f">
        <select id="plan" name="plan">
          <option value="free">Free</option>
          <option value="pro">Pro</option>
        </select>
        <input id="r1" type="radio" name="tier" value="a" checked>
        <input id="r2" type="radio" name="tier" value="b">
        <span id="hint">Must be 8+ chars</span>
        <input id="pw" type="password" aria-label="Password" aria-describedby="hint" aria-invalid="true">
        <fieldset disabled>
          <legend><input id="legend-ok" type="text"></legend>
          <input id="fs-blocked" type="text">
        </fieldset>
        <div inert><button id="inert-btn">Should not exist in AX</button></div>
      </form>
    </body></html>"#;

    let tab = fleet
        .create_tab_with_html("https://precision.nero.local/forms", html, None, false)
        .unwrap();

    // 1. <select> defaults to first non-disabled <option> ("free")
    let val = fleet.eval_js(&tab.id, "document.getElementById('plan').value").unwrap();
    assert_eq!(val.result.value.unwrap().as_str(), Some("free"));

    // 2. Clicking radio r2 checks r2 AND automatically unchecks peer radio r1
    fleet
        .act(&tab.id, AgentAction::Click { target: Some("#r2".into()), x: None, y: None })
        .await
        .unwrap();
    let radios = fleet
        .eval_js(&tab.id, "document.getElementById('r1').checked + ':' + document.getElementById('r2').checked")
        .unwrap();
    assert_eq!(radios.result.value.unwrap().as_str(), Some("false:true"));

    // 3. <fieldset disabled> blocks #fs-blocked, yet allows #legend-ok inside first <legend>
    let blocked = fleet
        .act(&tab.id, AgentAction::Type { target: "#fs-blocked".into(), text: "nope".into(), clear: true })
        .await
        .unwrap();
    assert!(!blocked.ok);

    let allowed = fleet
        .act(&tab.id, AgentAction::Type { target: "#legend-ok".into(), text: "yes".into(), clear: true })
        .await
        .unwrap();
    assert!(allowed.ok);

    // 4. [inert] excludes #inert-btn from AXTree, while aria-describedby populates AXNode description
    let ax = fleet.ax_tree(&tab.id).unwrap();
    assert!(!ax.iter().any(|n| {
        n.name
            .as_ref()
            .and_then(|v| v.value.as_ref())
            .and_then(|v| v.as_str())
            == Some("Should not exist in AX")
    }));
    let pw_ax = ax
        .iter()
        .find(|n| {
            n.name
                .as_ref()
                .and_then(|v| v.value.as_ref())
                .and_then(|v| v.as_str())
                == Some("Password")
        })
        .expect("Password AXNode");
    assert_eq!(
        pw_ax.description.as_ref().and_then(|d| d.value.as_ref()).and_then(|v| v.as_str()),
        Some("Must be 8+ chars")
    );
    assert!(pw_ax.properties.iter().any(|p| p.name == "invalid"));
}

#[tokio::test]
async fn article_reader_tight_container_gfm_tables_lists_and_json_ld_fallback() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let html = r#"<!DOCTYPE html>
    <html><head><title>Deep Dive</title></head><body>
      <div id="outer-wrapper">
        <div class="promo-sidebar"><p>Subscribe now for unlimited newsletter spam!</p></div>
        <article>
          <h1>Precision Benchmark Report</h1>
          <p>This report compares <strong>memory density</strong> and <em>throughput</em> across browser engines with extreme care, precision, and repeatability.</p>
          <ol><li>First step</li><li>Second step</li></ol>
          <table>
            <thead><tr><th>Browser</th><th>10k Tabs</th></tr></thead>
            <tbody><tr><td>Nero</td><td>95 MB</td></tr></tbody>
          </table>
        </article>
      </div>
    </body></html>"#;

    let tab = fleet
        .create_tab_with_html("https://precision.nero.local/art", html, None, false)
        .unwrap();
    let art = fleet.read_article(&tab.id).unwrap();
    assert!(!art.plain_text.contains("newsletter spam"));
    assert!(art.markdown.contains("**memory density**"));
    assert!(art.markdown.contains("*throughput*"));
    assert!(art.markdown.contains("1. First step"));
    assert!(art.markdown.contains("| Browser | 10k Tabs |"));
    assert!(art.markdown.contains("| --- | --- |"));

    // SPA shell with full JSON-LD articleBody fallback
    let spa = r#"<html><head><title>SPA News</title>
      <script type="application/ld+json">{"@type":"NewsArticle","headline":"JSON-LD Fallback","articleBody":"This full article body was embedded in JSON-LD inside a JavaScript SPA shell and extracted cleanly with zero headless browser overhead for instant AI agent consumption."}</script>
      </head><body><div id="root">Loading...</div></body></html>"#;
    let spa_tab = fleet
        .create_tab_with_html("https://precision.nero.local/spa", spa, None, false)
        .unwrap();
    let spa_art = fleet.read_article(&spa_tab.id).unwrap();
    assert_eq!(spa_art.title, "JSON-LD Fallback");
    assert!(spa_art.plain_text.contains("embedded in JSON-LD"));
}

#[tokio::test]
async fn es6_javascript_hoisting_this_destructuring_spread_switch_map_set_promise_events() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let tab = fleet
        .create_tab_with_html("https://precision.nero.local/js", "<html><body><button id='b'>Go</button></body></html>", None, false)
        .unwrap();

    let res = fleet
        .eval_js(
            &tab.id,
            r#"
            // 1. Function hoisting
            const hoisted = add(2, 3);
            function add(a, b) { return a + b; }

            // 2. `this` binding inside object method + destructuring + spread + computed keys
            const key = "dyn";
            const base = { x: 10, [key]: 7, inc(n) { return this.x + n; } };
            const copy = { ...base, y: 20 };
            delete copy.y;
            const { x, dyn: d } = copy;
            const arr = [1, ...[2, 3]];
            const [first, second] = arr;

            // 3. switch + do..while + exponentiation
            let sw = "";
            switch (hoisted) {
                case 5: sw = "five"; break;
                default: sw = "other";
            }
            let c = 0;
            do { c++; } while (c < 2);
            const pow = 2 ** 4;

            // 4. Map, Set, Promise.resolve().then() (real ES2023 microtask order!)
            const m = new Map([["k", 99]]);
            m.set("z", 1);
            const s = new Set([1, 1, 2, 3]);
            let pVal = 0;
            const p = Promise.resolve(21).then(v => { pVal = v * 2; });

            // 5. DOM addEventListener + click()
            let clicks = 0;
            const btn = document.getElementById("b");
            btn.addEventListener("click", () => { clicks++; });
            btn.click();
            btn.click();

            p.then(() => JSON.stringify({
                hoisted,
                method: base.inc(5),
                x, d, first, second,
                hasY: "y" in copy,
                sw, c, pow,
                mapGet: m.get("k"), mapSize: m.size, setSize: s.size,
                pVal, clicks
            }));
            "#,
        )
        .unwrap();

    assert!(res.exception.is_none(), "JS error: {:?}", res.exception);
    let parsed: serde_json::Value =
        serde_json::from_str(res.result.value.unwrap().as_str().unwrap()).unwrap();
    assert_eq!(parsed["hoisted"], 5);
    assert_eq!(parsed["method"], 15);
    assert_eq!(parsed["x"], 10);
    assert_eq!(parsed["d"], 7);
    assert_eq!(parsed["first"], 1);
    assert_eq!(parsed["second"], 2);
    assert_eq!(parsed["hasY"], false);
    assert_eq!(parsed["sw"], "five");
    assert_eq!(parsed["c"], 2);
    assert_eq!(parsed["pow"], 16);
    assert_eq!(parsed["mapGet"], 99);
    assert_eq!(parsed["mapSize"], 2);
    assert_eq!(parsed["setSize"], 3);
    assert_eq!(parsed["pVal"], 42);
    assert_eq!(parsed["clicks"], 2);
}

#[tokio::test]
async fn live_meta_refresh_and_windows_1256_persian_charset() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
            let resp: Vec<u8> = if path == "/go" {
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<html><head><meta http-equiv=\"refresh\" content=\"0;url=/fa-legacy\"></head><body>Redirecting...</body></html>".to_vec()
            } else {
                // Persian "سلام" encoded in legacy Windows-1256 (س=0xD3 ل=0xE1 ا=0xC7 م=0xE3)
                let mut body = b"<html><head><title>Legacy</title></head><body><h1>".to_vec();
                body.extend_from_slice(&[0xD3, 0xE1, 0xC7, 0xE3]);
                body.extend_from_slice(b"</h1></body></html>");
                let mut out = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=windows-1256\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                out.extend_from_slice(&body);
                out
            };
            let _ = sock.write_all(&resp).await;
        }
    });

    let fleet = BrowserFleet::new(FleetConfig::default());
    let tab = fleet
        .create_tab(Some(&format!("http://{addr}/go")), None)
        .await
        .unwrap();

    assert_eq!(tab.url, format!("http://{addr}/fa-legacy"));
    let text = fleet.eval_js(&tab.id, "document.querySelector('h1').textContent").unwrap();
    assert_eq!(text.result.value.unwrap().as_str(), Some("سلام"));

    server.abort();
}

#[tokio::test]
async fn wikipedia_multi_section_reader_title_and_edit_chrome_stripping() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let html = r#"<!DOCTYPE html>
    <html lang="fa"><head>
      <title>تخت جمشید - ویکی‌پدیا، دانشنامهٔ آزاد</title>
      <script type="application/ld+json">
        {"@type":"Article","name":"تخت جمشید","headline":"پایتخت تشریفاتی هخامنشیان"}
      </script>
    </head><body>
      <h1 id="firstHeading">تخت جمشید</h1>
      <div id="mw-content-text">
        <div class="mw-parser-output">
          <div class="shortdescription">پایتخت تشریفاتی هخامنشیان</div>
          <p>تخت جمشید یا پارسه نام یکی از شهرهای باستانی ایران است که در استان فارس و در نزدیکی شهر مرودشت قرار دارد و طی سده‌های متمادی پایتخت تشریفاتی شاهنشاهی هخامنشی بوده است.</p>
          <section>
            <h2>تاریخچه<span class="mw-editsection">[<a href="/edit">ویرایش</a> | <a href="/edit-src">ویرایش متنی</a>]</span></h2>
            <p>ساخت تخت جمشید به فرمان داریوش بزرگ در حدود سال ۵۱۸ پیش از میلاد آغاز شد و توسط خشایارشا و اردشیر یکم ادامه یافت و کاخ‌های باعظمتی همچون آپادانا و تچر ساخته شد.</p>
          </section>
          <section>
            <h2>معماری و هنر<span class="mw-editsection">[<a href="/edit2">ویرایش</a>]</span></h2>
            <p>معماری تخت جمشید ترکیبی شگفت‌انگیز از هنر ایرانی و دستاوردهای هنرمندان ملل گوناگون شاهنشاهی است. ستون‌های بلند با سرستون‌های گاو و هما، سنگ‌نگاره‌های ظریف پلکان آپادانا، سیستم آب‌رسانی زیرزمینی مهندسی‌شده و کاخ صد ستون از برجسته‌ترین آثار این مجموعهٔ جهانی محسوب می‌شوند.</p>
          </section>
          <div class="navbox">جعبه‌های ناوبری ویکی‌پدیا نباید وارد مقاله شوند</div>
        </div>
      </div>
    </body></html>"#;

    let tab = fleet
        .create_tab_with_html("https://fa.wikipedia.org/wiki/Persepolis", html, None, false)
        .unwrap();
    let art = fleet.read_article(&tab.id).unwrap();

    // Real #firstHeading must win over Wikidata short description headline
    assert_eq!(art.title, "تخت جمشید");
    // Must include lead paragraph AND both sections (never truncated to just 1 deep <section>)
    assert!(art.plain_text.contains("پایتخت تشریفاتی شاهنشاهی هخامنشی"));
    assert!(art.plain_text.contains("داریوش بزرگ"));
    assert!(art.plain_text.contains("ستون‌های بلند"));
    // Must strip MediaWiki edit chrome & navbox
    assert!(!art.markdown.contains("ویرایش متنی"));
    assert!(!art.markdown.contains("[ویرایش"));
    assert!(!art.plain_text.contains("جعبه‌های ناوبری"));
}

#[tokio::test]
async fn page_image_discovery_ranks_content_before_ui_chrome() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let html = r#"<!DOCTYPE html>
    <html><body>
      <header>
        <img src="/static/images/icons/site-icon.svg" alt="icon" width="20" height="20">
        <img src="/assets/brand-wordmark.svg" alt="Wikipedia" width="120" height="22">
        <img src="/favicon.ico" alt="fav" width="16" height="16">
      </header>
      <main>
        <figure>
          <img src="https://cdn.example.org/photos/persepolis-gate.jpg" alt="دروازه ملل تخت جمشید" width="1024" height="680">
          <figcaption>نمای دروازه ملل در طلوع آفتاب</figcaption>
        </figure>
        <img src="https://cdn.example.org/photos/apadana.jpg" alt="کاخ آپادانا" width="800" height="600">
      </main>
    </body></html>"#;

    let tab = fleet
        .create_tab_with_html("https://example.org/persepolis", html, None, false)
        .unwrap();
    let imgs = fleet.list_images(&tab.id, None).unwrap();

    assert_eq!(imgs.len(), 5);
    assert!(!imgs[0].is_ui_chrome);
    assert_eq!(imgs[0].index, 0);
    assert!(imgs[0].src.contains("persepolis-gate.jpg"));
    assert!(!imgs[1].is_ui_chrome);
    assert!(imgs[1].src.contains("apadana.jpg"));
    assert!(imgs[2].is_ui_chrome);
    assert!(imgs[3].is_ui_chrome);
    assert!(imgs[4].is_ui_chrome);
}
