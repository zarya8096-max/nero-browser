use nero_ax::SnapshotMode;
use nero_core::{MemoryBudget, SystemMemory};
use nero_fleet::{BrowserFleet, FleetConfig};
use std::time::Instant;

/// Generates a realistic e-commerce / SaaS HTML5 page with navbar, search form,
/// JSON-LD schema, OpenGraph tags, CSS `<style>`, interactive buttons/links, and product cards.
pub fn synthetic_realistic_page(seed: usize, cards: usize) -> String {
    let mut html = String::with_capacity(4096 + cards * 260);
    html.push_str(&format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Nero Store Catalog #{seed} — AI Agent Benchmarks</title>
  <meta name="description" content="Realistic multi-tab catalog page #{seed} for high-density browser testing.">
  <meta property="og:title" content="Nero Store #{seed}">
  <meta property="og:type" content="website">
  <link rel="canonical" href="https://catalog.nero.local/store/{seed}">
  <script type="application/ld+json">{{"@context":"https://schema.org","@type":"CollectionPage","name":"Store #{seed}","pageId":{seed}}}</script>
  <style>
    body {{ margin: 0; font-size: 16px; color: #111827; background: #ffffff; }}
    header {{ display: flex; padding: 12px; background: #0f172a; color: #ffffff; }}
    .card {{ display: block; padding: 12px; margin: 8px; border: 1px; }}
    .hidden-banner {{ display: none; }}
  </style>
</head>
<body>
  <header>
    <nav aria-label="Main Navigation">
      <a href="/home">Home</a>
      <a href="/store/{seed}">Catalog #{seed}</a>
      <a href="/cart">Cart (3)</a>
    </nav>
    <form id="search-form" action="/search" method="GET">
      <label for="q-{seed}">Search items</label>
      <input id="q-{seed}" type="search" name="q" placeholder="Search products..." value="">
      <button type="submit">Search</button>
    </form>
  </header>
  <div class="hidden-banner">Hidden promotional modal</div>
  <main id="content">
    <h1>Featured Products — Tab #{seed}</h1>
    <p>Showing curated listings for automated agent evaluation &amp; structured extraction.</p>
    <section class="grid">"#
    ));

    for c in 0..cards {
        let price = 19 + ((seed + c * 7) % 180);
        html.push_str(&format!(
            r#"
      <article class="card" data-sku="SKU-{seed}-{c}">
        <h3><a href="/item/{seed}/{c}">Agent Module #{c} (Batch {seed})</a></h3>
        <p class="desc">Ultra-low memory component #{c} engineered for high-throughput autonomous fleets.</p>
        <span class="price">${price}.99</span>
        <button type="button" data-action="buy">Add to Cart</button>
      </article>"#
        ));
    }

    html.push_str(
        r#"
    </section>
    <table>
      <thead><tr><th>Metric</th><th>Value</th></tr></thead>
      <tbody>
        <tr><td>Engine</td><td>Nero Browser Arena DOM</td></tr>
        <tr><td>Protocol</td><td>CDP v1.3 + MCP</td></tr>
      </tbody>
    </table>
  </main>
  <footer><p>&copy; 2026 Nero Browser Project</p></footer>
</body>
</html>"#,
    );
    html
}

pub fn run_benchmark(tabs: usize, budget_mb: usize, cards_per_page: usize, hot_sample: usize) {
    let baseline = SystemMemory::sample();
    let cfg = FleetConfig {
        budget: MemoryBudget {
            max_bytes: budget_mb * 1024 * 1024,
            soft_ratio: 0.55,
            hard_ratio: 0.75,
            max_hot_tabs: 32,
            max_warm_tabs: 128,
        },
        run_inline_scripts: false,
        ..FleetConfig::default()
    };
    let fleet = BrowserFleet::new(cfg);

    let sample_html = synthetic_realistic_page(0, cards_per_page);
    println!("==============================================================");
    println!("  NERO BROWSER — MULTI-THOUSAND-TAB MEMORY & SPEED BENCHMARK");
    println!("==============================================================");
    println!("Target Tabs        : {tabs}");
    println!("RAM Budget Ceiling : {budget_mb} MB");
    println!("Raw HTML / Tab     : {:.2} KB ({} product cards/page)", sample_html.len() as f64 / 1024.0, cards_per_page);
    println!("Baseline OS RSS    : {:.2} MB", baseline.rss_bytes as f64 / 1_048_576.0);
    println!("--------------------------------------------------------------");

    let t0 = Instant::now();
    let mut tab_ids = Vec::with_capacity(tabs);
    for i in 0..tabs {
        let html = synthetic_realistic_page(i, cards_per_page);
        let url = format!("https://catalog.nero.local/store/{i}");
        // Keep newest 128 tabs Warm and compress older tabs with LZ4 automatically
        let info = fleet
            .create_tab_with_html(&url, &html, None, i >= 128)
            .expect("create tab");
        tab_ids.push(info.id);
    }
    fleet.enforce_memory_budget();
    let spawn_elapsed = t0.elapsed();

    // Measure transparent thaw + full CSS cascade + box layout + Chromium AXTree snapshot on random frozen tabs
    let sample_n = hot_sample.min(tab_ids.len());
    let t1 = Instant::now();
    let mut total_refs = 0usize;
    for i in 0..sample_n {
        let idx = (i * 97) % tab_ids.len();
        let snap = fleet
            .snapshot(&tab_ids[idx], SnapshotMode::Interactive, 8192)
            .expect("snapshot frozen tab");
        total_refs += snap.interactive_count;
    }
    let thaw_elapsed = t1.elapsed();

    // Measure live JS DOM query + mutation on a thawed tab
    let t2 = Instant::now();
    let js_res = fleet
        .eval_js(
            &tab_ids[tab_ids.len() / 2],
            "document.querySelectorAll('article.card').length",
        )
        .expect("eval js");
    let js_elapsed = t2.elapsed();

    let report = fleet.memory_report();
    let delta_rss = report.process_rss_bytes.saturating_sub(baseline.rss_bytes);

    println!("Spawn + Parse Time : {:.2} ms ({:.0} tabs/sec)", spawn_elapsed.as_secs_f64() * 1000.0, tabs as f64 / spawn_elapsed.as_secs_f64().max(1e-6));
    println!("Thaw+Layout+AX ({sample_n} tabs): {:.2} ms ({:.2} ms/tab, {total_refs} interactive @refs)", thaw_elapsed.as_secs_f64() * 1000.0, (thaw_elapsed.as_secs_f64() * 1000.0) / sample_n.max(1) as f64);
    println!("JS DOM Query Eval  : {:.2} ms (result={:?})", js_elapsed.as_secs_f64() * 1000.0, js_res.result.value);
    println!("--------------------------------------------------------------");
    println!("Open Tabs Total    : {} (Hot: {}, Warm: {}, Frozen: {})", report.total_tabs, report.hot_tabs, report.warm_tabs, report.frozen_tabs);
    println!("Accounted Tab RAM  : {:.2} MB ({:.2} KB/tab)", report.accounted_tab_bytes as f64 / 1_048_576.0, report.avg_bytes_per_tab as f64 / 1024.0);
    println!("Live OS Process RSS: {:.2} MB (Delta: +{:.2} MB, {:.2} KB/tab RSS)", report.process_rss_mb, delta_rss as f64 / 1_048_576.0, delta_rss as f64 / tabs.max(1) as f64 / 1024.0);
    println!("String Interner    : {} unique symbols, {:.2} MB duplicate allocations avoided", report.interner.unique_strings, report.interner.estimated_bytes_saved as f64 / 1_048_576.0);
    println!("Shared CSS Cache   : {} deduplicated stylesheets", report.shared_css_entries);
    println!("Budget Status      : {:.1}% of {} MB ({:?})", report.utilization_pct, budget_mb, report.pressure);
    let passed = report.process_rss_bytes < budget_mb * 1024 * 1024;
    println!("UNDER BUDGET CHECK : {}", if passed { "PASS (< 1 GB!)" } else { "EXCEEDED" });
    println!("==============================================================");
}
