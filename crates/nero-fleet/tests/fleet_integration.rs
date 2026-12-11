use nero_ax::SnapshotMode;
use nero_core::MemoryBudget;
use nero_fleet::{AgentAction, BrowserFleet, FleetConfig, TabTier};

const SAMPLE_APP_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Nero Commerce</title>
  <meta property="og:title" content="Nero Commerce OG">
  <script type="application/ld+json">{"@type":"Product","name":"Hyper Browser","price":"0"}</script>
  <style>
    .secret { display: none; }
    button.primary { background-color: #2563eb; color: #ffffff; }
  </style>
</head>
<body>
  <header><nav><a href="/docs">Documentation</a></nav></header>
  <div class="secret">Should not appear in AXTree</div>
  <main>
    <h1>Autonomous Web Agent Portal</h1>
    <form action="/search" method="GET">
      <label for="query">Search Query</label>
      <input id="query" name="q" type="search" placeholder="Type query...">
      <input id="agree" type="checkbox" name="terms">
      <button class="primary" type="button" onclick="document.title = 'Clicked!'">Run Agent</button>
    </form>
    <table>
      <thead><tr><th>Engine</th><th>1000 Tabs RAM</th></tr></thead>
      <tbody><tr><td>Nero Browser</td><td>&lt; 100 MB</td></tr></tbody>
    </table>
  </main>
</body>
</html>"#;

#[tokio::test]
async fn end_to_end_agent_interaction_and_extraction() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let tab = fleet
        .create_tab_with_html("https://nero.local/portal", SAMPLE_APP_HTML, None, false)
        .unwrap();

    // 1. AXTree & @refs hide display:none content and assign deterministic interactive handles
    let snap = fleet.snapshot(&tab.id, SnapshotMode::Interactive, 8192).unwrap();
    assert!(!snap.text.contains("Should not appear in AXTree"));
    assert!(snap.interactive_count >= 4, "expected link + search + checkbox + button");

    // 2. Type into search input by CSS selector & toggle checkbox
    fleet
        .act(
            &tab.id,
            AgentAction::Type {
                target: "#query".into(),
                text: "rust browser".into(),
                clear: true,
            },
        )
        .await
        .unwrap();
    fleet
        .act(
            &tab.id,
            AgentAction::Click {
                target: Some("#agree".into()),
                x: None,
                y: None,
            },
        )
        .await
        .unwrap();
    fleet
        .act(
            &tab.id,
            AgentAction::Click {
                target: Some("button.primary".into()),
                x: None,
                y: None,
            },
        )
        .await
        .unwrap();

    // 3. Verify live JS DOM state & Chromium fingerprint
    let eval = fleet
        .eval_js(
            &tab.id,
            "JSON.stringify({ title: document.title, q: document.getElementById('query').value, checked: document.getElementById('agree').checked, wd: navigator.webdriver })",
        )
        .unwrap();
    let val = eval.result.value.unwrap();
    let s = val.as_str().unwrap();
    assert!(s.contains("\"title\":\"Clicked!\""));
    assert!(s.contains("\"q\":\"rust browser\""));
    assert!(s.contains("\"checked\":true"));
    assert!(s.contains("\"wd\":false"));

    // 4. Structured extraction (JSON-LD, OpenGraph, Tables, Forms, Markdown)
    let ext = fleet.extract(&tab.id).unwrap();
    assert_eq!(ext.open_graph.get("og:title").map(String::as_str), Some("Nero Commerce OG"));
    assert_eq!(ext.json_ld.len(), 1);
    assert_eq!(ext.tables.len(), 1);
    assert_eq!(ext.forms.len(), 1);
    assert!(ext.markdown.contains("Autonomous Web Agent Portal"));

    // 5. Synthetic PNG & SVG wireframe screenshots
    let png = fleet.screenshot_png(&tab.id).unwrap();
    assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    let svg = fleet.screenshot_svg(&tab.id).unwrap();
    assert!(svg.starts_with("<svg") && svg.contains("@e1"));
}

#[tokio::test]
async fn two_thousand_tabs_stay_strictly_under_one_gigabyte() {
    let cfg = FleetConfig {
        budget: MemoryBudget {
            max_bytes: 900 * 1024 * 1024,
            soft_ratio: 0.55,
            hard_ratio: 0.75,
            max_hot_tabs: 16,
            max_warm_tabs: 64,
        },
        run_inline_scripts: false,
        ..FleetConfig::default()
    };
    let fleet = BrowserFleet::new(cfg);

    let mut ids = Vec::with_capacity(2000);
    for i in 0..2000 {
        let html = format!(
            "<!DOCTYPE html><html><head><title>Tab {i}</title></head><body><h1>Page {i}</h1><a href=\"/p/{i}\">Open {i}</a><input name=\"q\" value=\"v{i}\"></body></html>"
        );
        let info = fleet
            .create_tab_with_html(&format!("https://fleet.local/{i}"), &html, None, i >= 64)
            .unwrap();
        ids.push(info.id);
    }
    fleet.enforce_memory_budget();

    let rep = fleet.memory_report();
    assert_eq!(rep.total_tabs, 2000);
    assert!(rep.frozen_tabs >= 1900, "expected >=1900 frozen tabs, got {}", rep.frozen_tabs);
    assert!(
        rep.accounted_tab_bytes < 50 * 1024 * 1024,
        "2000 tabs accounted bytes should be < 50 MB, got {} bytes",
        rep.accounted_tab_bytes
    );
    assert!(
        rep.process_rss_bytes < 900 * 1024 * 1024,
        "process RSS must stay strictly < 900 MB, got {} MB",
        rep.process_rss_mb
    );

    // Transparently thaw a frozen tab on demand via snapshot & verify exact DOM integrity
    let target = &ids[1500];
    assert_eq!(fleet.tab_info(target).unwrap().tier, TabTier::Frozen);
    let snap = fleet.snapshot(target, SnapshotMode::Interactive, 4096).unwrap();
    assert!(snap.title.contains("Tab 1500"));
    assert!(snap.text.contains("Open 1500"));
    assert_eq!(fleet.tab_info(target).unwrap().tier, TabTier::Hot);
}
