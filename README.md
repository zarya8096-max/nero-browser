# Nero Browser

**English** | **[فارسی (Persian)](README.fa.md)**

**Ultra-lightweight Rust browser engine built specifically for AI agents & bots.**  
Open **thousands of concurrent tabs strictly under 1 GB RAM** — while keeping **Chromium-grade DOM, CSS layout, Accessibility Tree, JavaScript, Chrome DevTools Protocol (CDP v1.3), and native MCP**.

[![Rust](https://img.shields.io/badge/rust-2021-orange.svg)](https://www.rust-lang.org/)
[![Protocol](https://img.shields.io/badge/CDP-v1.3%20%2B%20MCP-blue.svg)](docs/CDP_COMPATIBILITY.md)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

---

## Why Nero Browser?

Standard headless Chromium is built to composite 60fps pixels onto a monitor — burning **150–400 MB per tab** (a V8 isolate, Blink renderer process, Skia GPU tiles, decoded media, and pointer-heavy C++ DOM trees per tab). Opening 1,000 tabs requires **150+ GB of RAM**.

AI agents and bots don't need 4K video compositors — they need **Chromium's intelligence & protocol compatibility** at massive concurrency:

- **10,000 parsed HTML5 tabs in `58.28 MB` total OS RSS** (**`5.25 KB/tab`**, `3.73 KB/tab` accounted DOM!) — and **200 real 1+ MB Wikipedia pages (~210 MB raw HTML, ~3.9M DOM nodes) in `151.79 MB` OS RSS**!
- **Hard RAM Budget Controller (`--max-memory-mb 900`)** monitoring real OS RSS (`/proc/self/statm`) with automatic **3-Tier LRU Lifecycle (`Hot -> Warm -> LZ4 Frozen`)**
- **Flat Arena DOM + Global String Interner**: entire HTML5 tree lives in 3 contiguous buffers (`nodes`, `attrs`, `text_slab`) with globally interned 4-byte `Sym` tag/attribute symbols
- **CSS3/4 Selector Engine + Blink UA Cascade + Headless Box Layout**: real `getBoundingClientRect()`, visibility/occlusion filtering, hit-testing, SHA-256 deduplicated stylesheets, plus zero-GPU PNG/SVG wireframe screenshots
- **Chromium Accessibility Tree (AXTree) + AccName 1.2 + Deterministic `@e1` Agent Refs**: token-efficient snapshots (90%+ fewer LLM tokens than raw HTML) + structured Markdown, OpenGraph, Twitter Cards, JSON-LD, forms & tables extractors
- **Zero-Idle-RAM QuickJS-NG ES2023+ Engine (`nero-js`)**: real standards-compliant **QuickJS-NG** (`class`/`#private`, `async`/`await`, real `Promise` microtask queue, `RegExp`, `Proxy`, `Reflect`, `Symbol`, `BigInt`, `TypedArray`, `WeakMap`/`WeakSet`, `eval`, `new Function`, bitwise ops) + Chromium DOM/BOM (`Event`/`CustomEvent` bubbling, `MutationObserver`, `el.style` & `dataset` proxies, `DocumentFragment`, `DOMParser`, **`fetch()`**, **`XMLHttpRequest`**, `Headers`/`Request`/`Response`/`Blob`/`FormData`/`AbortController`, `URL`/`URLSearchParams`, `TextEncoder`/`TextDecoder`, `crypto.randomUUID`/`getRandomValues`, `history`, `matchMedia`, `HTMLMediaElement`, `Canvas2D`, timers, `alert`/`confirm`/`prompt`) with **uncatchable memory + timeout interrupt sandboxing** and **0 bytes retained per idle tab**
- **Chromium 134 Network Stack (`nero-net`)**: async **`tokio-rustls` TLS 1.3** + **ALPN HTTP/2 (`h2`) multiplexing** + **HTTP/1.1 keep-alive pooling**, pure-Rust **`gzip`, `deflate`, `brotli` (`br`), and `zstd`** decompression with 64 MB bomb caps, **SSRF / DNS-rebinding pinning (`SecurityPolicy`, `--block-private-ips`)**, **HTTP `CONNECT` & SOCKS5 proxy support (`--proxy`)**, glob/resource-type rules, RFC 6265 cookies, shared LRU cache, plus **open multi-provider web search**
- **Full Page Subresource Loader (`nero-fleet`)**: loads external `<link rel="stylesheet">`, CSS `@import`, `@layer`/`@supports`, ordered `<script src="...">` (`defer`), discovers child `<iframe>`s, fires `DOMContentLoaded`/`load`, runs `Page.addScriptToEvaluateOnNewDocument` init scripts, stores per-request response bodies in a bounded per-tab LRU, and streams real-time browser events over a broadcast bus
- **Streaming Chrome DevTools Protocol (CDP v1.3)**: non-blocking concurrent WebSocket across **17 domains** including real **`Network.requestWillBeSent`/`responseReceived`/`loadingFinished`/`loadingFailed`/`getResponseBody(requestId)`**, **`Fetch.enable`/`requestPaused`/`continueRequest`/`failRequest`/`fulfillRequest`**, **`Page.printToPDF`** (pure-Rust PDF 1.4), **`Page.addScriptToEvaluateOnNewDocument`**, `Runtime.evaluate(awaitPromise: true)`, full-page PNG screenshots, optional **`--auth-token`**, and safe localhost-only default CORS (`--cors-allow-all` to opt out)
- **Ultra-Fast Readability Article Reader (`nero-ax::reader`)**: strips nav/ads/sidebars/edit-chrome directly from the flat Arena DOM in microseconds (extracting clean multi-section Markdown, reading time, LLM token count, quotes, code blocks, author & inline images) + parallel multi-URL batch reader (`POST /v1/articles/read`) with zero retained DOM bloat
- **Zero-Decode Multimodal Image Viewer & Search (`nero-net::images`)**: discovers all `<img>`, `<picture>`, `srcset`, `<figure>`, and `og:image` entries with **0 pixel RAM** and ranks real content images ahead of UI icons/wordmarks, parses PNG/JPEG/GIF/WebP/BMP/SVG dimensions straight from raw headers, searches images via Wikimedia Commons (strict `image/*` MIME & relevance ranking), NASA Open Images (`provider=nasa`), Openverse, or across all open/frozen fleet tabs (`provider=fleet`), serves native MCP `{ "type": "image" }` multimodal blocks for Vision LLMs, and enforces a strict **16 MiB bounded global LRU image cache**
- **Passive Access-Gate Detection & Human Handoff (`nero-ax::gate`)**: detects CAPTCHA/human-verification gates (reCAPTCHA, hCaptcha, Cloudflare Turnstile, Altcha) and halts cleanly with `human_handoff_required: true` instead of attempting automated bypass
- **Native Model Context Protocol (MCP)**: **24 agent tools** (including multimodal vision, `browser_search`, `browser_batch_act`, `browser_history`, `browser_network_rules`) over both `stdio` (`nero-browser mcp`) and HTTP (`POST /mcp`)
- **Optional Tier-4 Hybrid Chromium Escalation Bridge (`--chromium-bridge`)**: run 99.5% of tabs at ~10 KB each in Nero, and seamlessly escalate rare WebGL/heavy-SPA tabs to a pooled real Chromium worker with cookie & DOM sync!

---

## Measured Benchmarks (Real OS RSS)

Measured with `nero-browser bench` (5.93 KB realistic HTML5 page per tab with CSS, JSON-LD, OpenGraph, forms, tables, and 29 interactive `@ref` controls):

| Open Tabs | Live OS RSS | RSS / Tab | Accounted DOM | Tier Split (Hot / Warm / Frozen) | Interner Saved | Budget (`900 MB`) |
|---:|---:|---:|---:|---|---:|---:|
| **1,000** | **28.14 MB** | 20.84 KB | 14.65 MB | 30 / 125 / 845 | 9.01 MB | **3.1% — PASS** |
| **5,000** | **67.79 MB** | 12.36 KB | 50.43 MB | 32 / 129 / 4,839 | 44.84 MB | **7.5% — PASS** |
| **10,000** | **58.28 MB** | **5.25 KB** | **36.47 MB** | 32 / 129 / 9,839 | 90.54 MB | **6.5% — PASS** |

Real-world heavy pages audit (**1.05 MB live English & Persian Wikipedia articles**, ~19,461 DOM nodes per page):
- **51 heavy 1+ MB Wikipedia tabs (frozen):** **`34.96 MB` live OS RSS** (`293 KB/tab`, vs ~15 GB in Chromium)
- **200 heavy 1+ MB Wikipedia tabs (~210 MB raw HTML, ~3.9M DOM nodes) under 300 MB budget:** **`151.79 MB` live OS RSS** (`50.6%` of 300 MB cap)

See full methodology and timings in [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

---

## Architecture Overview

```
AI Agents / Bots / Playwright / Puppeteer / MCP Clients / REST
   |                 |                    |               |
   v                 v                    v               v
[CDP v1.3 WS]  [Native MCP]        [REST Agent API]  [Live Dashboard /]
   +-----------------+--------------------+---------------+
                                 |
                                 v
                  +------------------------------+
                  |  BrowserFleet (nero-fleet)   |
                  |  Hard <1GB Budget Controller |
                  +--------------+---------------+
                                 |
      +--------------------------+--------------------------+
      v                          v                          v
 [Tier 0: Hot]   --LRU-->  [Tier 1: Warm]   --LZ4-->  [Tier 2: Frozen]
 Arena DOM + CSS           Arena DOM only             Single LZ4 Box<[u8]>
 + Layout + AXTree         (evicts layout/AX)         (~3-12 KB / tab)
 (~80-200 KB)              (~25-60 KB)                Auto-thaws <1ms
                                                            |
                                                 [Optional Tier 3: Blink]
                                                 Chromium CDP Escalation
```

Deep dive in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Quick Start

### 1. Build from Source

```bash
git clone https://github.com/zarya8096-max/nero-browser.git
cd nero-browser
cargo build --release --bin nero-browser
```

### 2. Run the Multi-Thousand-Tab Benchmark

```bash
./target/release/nero-browser bench --tabs 5000 --budget-mb 900
```

### 3. Start the Browser Server (CDP + REST + HTTP MCP + Live Dashboard)

```bash
./target/release/nero-browser serve --host 127.0.0.1 --port 9222 --max-memory-mb 900
```

- **Live Telemetry Dashboard**: `http://127.0.0.1:9222/`
- **CDP v1.3 Discovery**: `http://127.0.0.1:9222/json/version` & `ws://127.0.0.1:9222/devtools/browser`
- **REST Agent API**: `http://127.0.0.1:9222/v1/tabs`
- **HTTP MCP Endpoint**: `http://127.0.0.1:9222/mcp`
- **Prometheus Metrics**: `http://127.0.0.1:9222/metrics`

### 4. Connect AI Agents via Native MCP (`stdio`)

Add to Claude Desktop, Cursor, Antigravity, or any MCP client ([examples/mcp_config.json](examples/mcp_config.json)):

```json
{
  "mcpServers": {
    "nero-browser": {
      "command": "nero-browser",
      "args": ["mcp", "--max-memory-mb", "900"]
    }
  }
}
```

### 5. One-Shot CLI Fetch & JS Evaluation

```bash
# Compact Chromium AXTree + @e1 interactive refs
nero-browser fetch https://example.com --format interactive

# Structured JSON intelligence (Markdown, OpenGraph, JSON-LD, forms, tables, links)
nero-browser fetch https://example.com --format extract

# Ultra-fast Readability article reader
nero-browser read https://example.com

# Discover & filter images on a page without decoding pixel buffers
nero-browser images https://example.com --query logo

# Search public images rapidly (Wikimedia Commons, NASA, or Openverse)
nero-browser img-search "rust crab" --limit 5

# Search the open web rapidly (Wikipedia multilingual, Hacker News, or arXiv)
nero-browser search "تخت جمشید" --provider wikipedia --lang fa --limit 5
nero-browser search "rust async" --provider hn --limit 5

# Execute JS with live DOM + Chromium 134 navigator bindings
nero-browser eval https://example.com "JSON.stringify({ title: document.title, links: document.links.length })"
```

### 6. Hybrid Chromium Escalation (Optional)

Run a single pooled headless Chrome on port `9223` and attach it as Tier-4 escalation for WebGL/Canvas/SPA outliers:

```bash
nero-browser serve --port 9222 --max-memory-mb 900 \
  --chromium-bridge ws://127.0.0.1:9223/devtools/browser/<id>
```

---

## REST Agent API Highlights

| Method & Endpoint | Description |
|---|---|
| `POST /v1/tabs` | Open a tab (`{ "url": "..." }` or `{ "html": "..." }`) |
| `POST /v1/tabs/bulk` | Spawn hundreds/thousands of tabs with instant auto-tiering |
| `POST /v1/tabs/:id/navigate` | Navigate tab using Chromium 134 TLS/headers & context cookies |
| `GET /v1/tabs/:id/snapshot?mode=interactive` | Token-efficient AXTree / `@e1` refs / Markdown snapshot |
| `POST /v1/tabs/:id/act` | Act by `@ref`, CSS selector, or `(x, y)`: `click` (incl. `<label>` & `javascript:` links), `type`, `select`, `press`, `scroll` + real HTML5 `POST`/`GET` forms |
| `POST /v1/tabs/:id/batch-act` | Run multi-step action sequences in one low-latency round trip |
| `POST /v1/tabs/:id/back` / `forward` | Navigate browser history without duplicating entries |
| `POST /v1/tabs/:id/eval` | Run sandboxed JS with live DOM & BOM bindings |
| `GET /v1/tabs/:id/extract` | Extract Markdown, OpenGraph, JSON-LD, headings, links, forms, tables |
| `GET /v1/tabs/:id/article` | Ultra-fast Readability article extraction + passive access-gate check |
| `POST /v1/articles/read` | Parallel zero-bloat batch article reader across multiple URLs |
| `GET /v1/search?q=...` | Search open web (`wikipedia`, `hn`, `arxiv`) or across all fleet tabs (`fleet`) |
| `GET /v1/tabs/:id/images?q=...` | Discover & filter page images without allocating pixel memory |
| `GET /v1/tabs/:id/images/:idx` | View image metadata + base64 (or `?raw=1` binary) via 16 MiB LRU cache |
| `GET /v1/images/search?q=...` | Search images via `wikimedia`, `nasa`, `openverse`, or `fleet` (all open tabs) |
| `GET\|POST\|DELETE /v1/network/rules` | Manage fleet-wide HTTP block/mock interception rules |
| `GET /v1/tabs/:id/gate` | Passive CAPTCHA / human-verification gate check for clean human handoff |
| `GET /v1/tabs/:id/screenshot?format=png\|svg` | Render lightweight wireframe screenshot with `@ref` overlays |
| `POST /v1/tabs/:id/freeze` / `thaw` | Manual LZ4 freeze/thaw |
| `POST /v1/tabs/:id/escalate` | Escalate tab through Hybrid Chromium Bridge |
| `GET /v1/memory` | Live OS RSS, budget utilization, tier split, interner savings |

---

## Workspace Crates

| Crate | Purpose |
|---|---|
| `nero-core` | Global `Sym` string interner, pure-Rust LZ4 codec, OS RSS monitor, Chrome 134 profiles |
| `nero-dom` | Flat 3-buffer Arena DOM, WHATWG-aligned HTML5 parser, entity decoder, binary snapshot |
| `nero-style` | CSS3/4 selector engine, cascade, Blink UA stylesheet, SHA-256 shared stylesheet cache |
| `nero-layout` | Headless box model layout, visibility, hit-testing, pure-Rust PNG & SVG renderer |
| `nero-ax` | Chromium `AXTree`, AccName 1.2, deterministic `@ref`s, Markdown/JSON-LD/form/table extractors |
| `nero-js` | Zero-idle-RAM pooled ECMAScript + live DOM/BOM runtime |
| `nero-net` | Async HTTP/1.1 + TLS 1.3 (`rustls`), Chrome 134 headers, RFC 6265 cookies, pure-Rust gzip/deflate |
| `nero-fleet` | 3-Tier Hot/Warm/Frozen tab fleet, isolated `BrowserContext`s, RAM budget enforcer, Chromium bridge |
| `nero-cdp` | Chrome DevTools Protocol v1.3 HTTP + WebSocket server (14 domains) |
| `nero-mcp` | Native Model Context Protocol server (`stdio` + HTTP JSON-RPC 2.0, **24 agent tools**) |
| `nero-cli` | `nero-browser` binary (`serve`, `mcp`, `bench`, `fetch`, `eval`, `read`, `images`, `img-search`, `search`) + embedded live dashboard |

---

## Examples

- [examples/playwright_connect.mjs](examples/playwright_connect.mjs) — Connect over WebSocket CDP v1.3, inspect AXTree, evaluate JS, check fleet RAM.
- [examples/fleet_1000_tabs.py](examples/fleet_1000_tabs.py) — Spawn 1,000 parsed HTML5 tabs via REST API and transparently thaw frozen tabs.
- [examples/mcp_config.json](examples/mcp_config.json) — Drop-in MCP client config.

---

## License

MIT — see [LICENSE](LICENSE).
