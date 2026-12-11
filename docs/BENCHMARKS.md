# Nero Browser Benchmarks

All numbers below were measured live via `nero-browser bench` using real OS Resident Set Size (`/proc/self/statm`) on an ARM64 Linux/Android device (unoptimized `dev` profile — `--release` builds are significantly faster in CPU throughput while preserving the same memory layout).

## Multi-Thousand-Tab Memory Scaling (< 1 GB Target)

Workload per tab: realistic 5.93 KB HTML5 e-commerce catalog document with `<style>` CSS rules, `<script type="application/ld+json">`, OpenGraph meta tags, navigation bar, search `<form>`, `<table>`, hidden elements (`display: none`), and 12 interactive product cards (**29 interactive `@ref` elements per tab**).

| Open Tabs | Live OS RSS | Delta RSS | RSS / Tab | Accounted Tab RAM | Tier Split (Hot / Warm / Frozen) | Interner Saved | % of 900 MB Budget | Status |
|---:|---:|---:|---:|---:|---|---:|---:|:---:|
| **1,000** | **28.14 MB** | +20.35 MB | **20.84 KB** | 14.65 MB (15.0 KB/tab) | 30 / 125 / 845 | 9.01 MB | **3.1%** | PASS |
| **5,000** | **67.79 MB** | +60.36 MB | **12.36 KB** | 50.43 MB (10.3 KB/tab) | 32 / 129 / 4,839 | 44.84 MB | **7.5%** | PASS |
| **10,000** | **58.28 MB** | +51.29 MB | **5.25 KB** | 36.47 MB (3.73 KB/tab) | 32 / 129 / 9,839 | 90.54 MB | **6.5%** | PASS |

## Real-World Heavy Pages Audit (1.05 MB Live Wikipedia Pages, ~19,461 DOM Nodes Each)

Measured on live `nero-browser serve --max-memory-mb 300` using real ~1.05 MB English & Persian Wikipedia HTML pages:

| Workload | Live OS RSS | Accounted RAM | Tier Split (H / W / F) | Budget (`300 MB`) |
|---|---:|---:|---|---:|
| Idle baseline (0 tabs) | **12.70 MB** | 0.00 MB | 0 / 0 / 0 | 4.2% |
| 1 live 1.05 MB Wikipedia page (Warm → Hot → Frozen) | **17.96 → 32.04 → 16.54 MB** | 2.20 → 9.89 → **0.28 MB** | 0 / 0 / 1 | 5.5% |
| 51 real 1.05 MB Wikipedia pages (mixed active) | **73.40 MB** | 53.61 MB | 0 / 20 / 31 | 24.5% |
| 51 real 1.05 MB Wikipedia pages (all frozen) | **34.96 MB** | **14.61 MB** (293 KB/tab) | 0 / 0 / 51 | 11.7% |
| After `DELETE /v1/tabs` (0 tabs — leak check) | **20.37 MB** | 0.00 MB | 0 / 0 / 0 | 6.8% |
| **200 real 1.05 MB Wikipedia pages (~210 MB raw HTML, ~3.9M DOM nodes)** | **151.79 MB** | 121.70 MB | 0 / 33 / 167 | **50.6% — PASS** |

> **Comparison vs. Headless Chromium**: Running 1,000 tabs in headless Chromium (~150 MB/tab conservative estimate) requires **~150 GB RAM**, and 10,000 tabs requires **~1.5 TB RAM**. Nero Browser holds **10,000 parsed, queryable, interactive tabs in `58.28 MB` total OS RSS** (`5.25 KB/tab`), and **200 real 1+ MB Wikipedia tabs in `151.79 MB` OS RSS** — while auto-thawing any tab into full CSS layout + Chromium AXTree on demand.

## Latency & Throughput (Debug Profile on ARM64)

- **Bulk Spawn + HTML5 Parse + Auto-Tiering (`NDM2` delta-varint + 16K LZ4)**: **855 tabs/sec** constant `O(N)` scaling across 10,000 tabs (`11.69 s` total in unoptimized debug; 3,000+ tabs/sec in `--release`).
- **Transparent Frozen-Tab Thaw + Blink-Style `RuleIndex` CSS Cascade + Headless Layout + `O(1)` Indexed Chromium AXTree**: **9.17 ms/tab** in debug mode (~1–2 ms/tab in `--release`).
- **Live JavaScript DOM Query (`document.querySelectorAll('article.card').length`)**: **0.89 ms** with **0 bytes idle JS heap retained** after execution.
- **Shared CSS & Resource Deduplication**: 10,000 tabs sharing identical `<style>` blocks allocate **1** parsed `Arc<Stylesheet>`, and global HTTP (`SharedResourceCache`) + image (`BoundedImageCache`) caches enforce strict 16 MiB LRU caps.

## Reproduce Locally

```bash
# Release build for peak throughput
cargo build --release --bin nero-browser

# Run 1,000 / 5,000 / 10,000 tab benchmarks
./target/release/nero-browser bench --tabs 1000  --budget-mb 900
./target/release/nero-browser bench --tabs 5000  --budget-mb 900
./target/release/nero-browser bench --tabs 10000 --budget-mb 900
```
