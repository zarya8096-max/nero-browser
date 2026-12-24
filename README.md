# Nero Browser

**English** | **[فارسی (Persian)](README.fa.md)**

**Ultra-lightweight Rust browser engine built specifically for AI agents & bots.**  
Open **thousands of concurrent tabs strictly under 1 GB RAM** — while keeping **Chromium-grade DOM, CSS layout, Accessibility Tree, JavaScript, Chrome DevTools Protocol (CDP v1.3), and native MCP**.

[![Rust](https://img.shields.io/badge/rust-2021-orange.svg)](https://www.rust-lang.org/)
[![Version](https://img.shields.io/badge/version-v1.0.0-purple.svg)](Cargo.toml)
[![Protocol](https://img.shields.io/badge/CDP-v1.3%20%2B%20MCP-blue.svg)](docs/CDP_COMPATIBILITY.md)
[![Tests](https://img.shields.io/badge/tests-68%2B%20passing-brightgreen.svg)](.github/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

---

## Why Nero Browser?

Standard headless Chromium is built to composite 60fps pixels onto a monitor — burning **150–400 MB per tab** (a V8 isolate, Blink renderer process, Skia GPU tiles, decoded media, and pointer-heavy C++ DOM trees per tab). Opening 1,000 tabs requires **150+ GB of RAM**.

AI agents and bots don't need 4K video compositors — they need **Chromium's intelligence & protocol compatibility** at massive concurrency:

- **10,000 parsed HTML5 tabs in `61.50 MB` total OS RSS** (**`5.78 KB/tab`**, `4.11 KB/tab` accounted DOM, **`6,330 tabs/sec`**!) — and **200 real 1+ MB Wikipedia pages (~210 MB raw HTML, ~3.9M DOM nodes) in `151.79 MB` OS RSS**!
- **Adaptive Soft RAM Budget (`--max-memory-mb 0`, default: 25% of host RAM clamped 1–4 GiB)** monitoring real OS RSS (`/proc/self/statm`) with automatic **3-Tier LRU Lifecycle (`Hot -> Warm -> LZ4 Frozen`)** — low memory by architecture, never starving real sites
- **Flat Arena DOM + Global String Interner**: entire HTML5 tree lives in 3 contiguous buffers (`nodes`, `attrs`, `text_slab`) with globally interned 4-byte `Sym` tag/attribute symbols
- **Blink-Aligned CSS3/4 Cascade & Layout Engine (`nero-style`, `nero-layout`)**: Flexbox Level 1 (`row`/`column`, `wrap`, `order`, `flex-grow`/`shrink`/`basis`, `justify-content`, `align-items`/`self`, `row-gap`/`column-gap`), CSS Grid tracks (`px`/`%`/`fr`/`auto`/`repeat`/`span`), inline line-box flow & wrapping, vertical margin collapsing, `margin: 0 auto` centering, column-aligned `<table>` (`colspan`), `z-index` paint/hit-test order, `transform: translate`, recursive `calc()`/`min()`/`max()`/`clamp()`, `@media prefers-color-scheme`/height/orientation, quote-safe declarations (`--*`, `data:`), plus rounded/shadowed PNG/SVG screenshots & Courier/paginated PDF 1.4
- **Chromium Accessibility Tree (AXTree) + AccName 1.2 + Deterministic `@e1` Agent Refs**: token-efficient snapshots (90%+ fewer LLM tokens than raw HTML) + structured Markdown, OpenGraph, Twitter Cards, JSON-LD, forms & tables extractors
- **Live Persistent QuickJS-NG ES2023+ & Web Platform Core (`nero-js`)**: bounded **`LiveJsSession`** actors (`--max-live-js 48`, `128 MB` heap cap, `96` fetch budget, `10s` timeout) keeping closures, timers, `MutationObserver`, and `event.preventDefault()` alive across `navigate` -> `click` -> `type`/`select` -> `eval`. Full **ES Modules**, **`IndexedDB`** (`IDBKeyRange`/cursors/transactions, persisted per origin), **`CacheStorage`** (`caches`), live **SSRF-checked `WebSocket`** (`WsHub`) & **`EventSource` (SSE)**, **`ring` WebCrypto** (`SHA-1/256/384/512`, `HMAC`, `AES-128/256-GCM`), deep circular **`structuredClone`**, **`BroadcastChannel`**, `TreeWalker`/`Range`/`PerformanceObserver`, `popstate`/`hashchange`, `AbortSignal.timeout`/`any`, `URL.canParse`, `Promise.withResolvers`, `FormData(form)`, `ResizeObserver`, `IntersectionObserver`, `customElements`, and `attachShadow`
- **Real Service Worker Engine + Nested `<iframe>`s + HTML5 Interactive Elements (`v0.5.0`)**: executes registered `navigator.serviceWorker.register('/sw.js')` scripts (`install` → `activate` → `fetch` interception via `FetchEvent.respondWith()` & `message`), fetches and parses child `<iframe>` documents (`src` + `srcdoc`) with `contentDocument` / `contentWindow.postMessage()` / live `window.frames` / CDP `Page.getFrameTree`, adds `<dialog>` (`show`/`showModal`/`close`), `<details>/<summary>` click toggle, `<template>.content`, plus SVG `<clipPath>`, `::before`/`::after` pseudo rendering, `dir="rtl"` & Persian/Arabic Unicode RTL alignment, 2-pass `box-shadow`, and framed `<img>`/`<iframe>` rendering
- **Chromium 134 Network Stack & Profile Persistence (`nero-net`)**: async **`tokio-rustls` TLS 1.3** + **ALPN HTTP/2 (`h2`) multiplexing** + **HTTP/1.1 keep-alive pooling**, pure-Rust **`gzip`, `deflate`, `brotli` (`br`), and `zstd`** decompression with 64 MB bomb caps, **RFC 9111 HTTP caching** (`Cache-Control: no-store|no-cache|max-age`, `ETag`/`If-None-Match`, `Last-Modified`/`If-Modified-Since`, `304 Not Modified`), computed `Sec-Fetch-Site`, **RFC 6265bis `__Secure-`/`__Host-` cookies**, `multipart/form-data` form encoding, origin-scoped `localStorage` shared across same-origin tabs, **atomic `--profile-dir` persistence** (`POST /v1/profile/save`), **SSRF / DNS-rebinding pinning**, **HTTP `CONNECT` & SOCKS5 proxy support**, glob/resource-type rules, and open multi-provider web search
- **Full Page Subresource Loader (`nero-fleet`)**: loads external `<link rel="stylesheet">`, CSS `@import`, `@layer`/`@supports`, ordered `<script src="...">` (`defer`), discovers child `<iframe>`s, fires `DOMContentLoaded`/`load`, runs `Page.addScriptToEvaluateOnNewDocument` init scripts, stores per-request response bodies in a bounded per-tab LRU, and streams real-time browser events over a broadcast bus
- **Streaming Chrome DevTools Protocol (CDP v1.3)**: non-blocking concurrent WebSocket across **17 domains** including real **`Network.requestWillBeSent`/`responseReceived`/`loadingFinished`/`loadingFailed`/`getResponseBody(requestId)`**, **`Fetch.enable`/`requestPaused`/`continueRequest`/`failRequest`/`fulfillRequest`**, **`Page.printToPDF`** (pure-Rust PDF 1.4), **`Page.addScriptToEvaluateOnNewDocument`**, `Runtime.evaluate(awaitPromise: true)`, full-page PNG screenshots, optional **`--auth-token`**, and safe localhost-only default CORS (`--cors-allow-all` to opt out)
- **Ultra-Fast Readability Article Reader (`nero-ax::reader`)**: strips nav/ads/sidebars/edit-chrome directly from the flat Arena DOM in microseconds (extracting clean multi-section Markdown, reading time, LLM token count, quotes, code blocks, author & inline images) + parallel multi-URL batch reader (`POST /v1/articles/read`) with zero retained DOM bloat
- **Zero-Decode Multimodal Image Viewer & Search (`nero-net::images`)**: discovers all `<img>`, `<picture>`, `srcset`, `<figure>`, and `og:image` entries with **0 pixel RAM** and ranks real content images ahead of UI icons/wordmarks, parses PNG/JPEG/GIF/WebP/BMP/SVG dimensions straight from raw headers, searches images via Wikimedia Commons (strict `image/*` MIME & relevance ranking), NASA Open Images (`provider=nasa`), Openverse, or across all open/frozen fleet tabs (`provider=fleet`), serves native MCP `{ "type": "image" }` multimodal blocks for Vision LLMs, and enforces a strict **64 MiB bounded global LRU image cache**
- **Passive Access-Gate Detection & Human Handoff (`nero-ax::gate`)**: detects CAPTCHA/human-verification gates (reCAPTCHA, hCaptcha, Cloudflare Turnstile, Altcha) and halts cleanly with `human_handoff_required: true` instead of attempting automated bypass
- **Native Model Context Protocol (MCP)**: **29 agent tools** (including multimodal vision, `browser_wait`, `browser_frames`, `browser_pdf`, `browser_save_profile`, `browser_console`, `browser_search`, `browser_batch_act`, `browser_history`, `browser_network_rules`) over both `stdio` (`nero-browser mcp`) and HTTP (`POST /mcp`)
- **Production-Ready Bot Fleet (`v1.0.0`)**: smart `wait_for` polling (`POST /v1/tabs/:id/wait`, CDP `Nero.waitFor`), idempotent `GET`/`HEAD` retry with `Retry-After` on `429|502|503|504`, `GET /health` & `/healthz`, expanded Prometheus `/metrics`, `GET /v1/tabs/:id/frames`, multi-stage [Dockerfile](Dockerfile), and [docs/PRODUCTION.md](docs/PRODUCTION.md)
- **Optional Tier-4 Hybrid Chromium Escalation Bridge (`--chromium-bridge`)**: run 99.5% of tabs at ~10 KB each in Nero, and seamlessly escalate rare WebGL/heavy-SPA tabs to a pooled real Chromium worker with cookie & DOM sync!

---

## Measured Benchmarks (Real OS RSS)

Measured with `nero-browser bench` (5.93 KB realistic HTML5 page per tab with CSS, JSON-LD, OpenGraph, forms, tables, and 29 interactive `@ref` controls):

| Open Tabs | Live OS RSS | Delta RSS / Tab | Accounted DOM | Tier Split (Hot / Warm / Frozen) | Interner Saved | Auto Budget (`1,803 MB`) |
|---:|---:|---:|---:|---|---:|---:|
| **5,000** | **41.93 MB** | 7.55 KB | 23.91 MB | 50 / 127 / 4,823 | 45.82 MB | **2.3% — PASS** |
| **10,000** | **61.50 MB** | **5.78 KB** | **40.10 MB** | 50 / 127 / 9,823 | 90.56 MB | **3.4% — PASS** |

Release binary (`nero-browser v0.3.0`, ARM64 Android): **`11 MB`**, spawn/parse throughput **`6,330–6,503 tabs/sec`**, JS DOM query eval **`~11.9–12.3 ms`** (`64 MiB` HTTP + `64 MiB` image bounded caches).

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
./target/release/nero-browser bench --tabs 5000
```

### 3. Start the Browser Server (CDP + REST + HTTP MCP + Live Dashboard)

```bash
./target/release/nero-browser serve --host 127.0.0.1 --port 9222 --max-memory-mb 0 --max-live-js 48 --profile-dir ./nero-profile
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
      "args": ["mcp", "--max-memory-mb", "0"]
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
nero-browser serve --port 9222 --max-memory-mb 0 \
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
| `GET /v1/tabs/:id/images/:idx` | View image metadata + base64 (or `?raw=1` binary) via 64 MiB LRU cache |
| `GET /v1/images/search?q=...` | Search images via `wikimedia`, `nasa`, `openverse`, or `fleet` (all open tabs) |
| `GET\|POST\|DELETE /v1/network/rules` | Manage fleet-wide HTTP block/mock interception rules |
| `GET /v1/tabs/:id/gate` | Passive CAPTCHA / human-verification gate check for clean human handoff |
| `GET /v1/tabs/:id/screenshot?format=png\|svg` | Render lightweight wireframe screenshot with `@ref` overlays |
| `POST /v1/tabs/:id/freeze` / `thaw` | Manual LZ4 freeze/thaw |
| `POST /v1/tabs/:id/escalate` | Escalate tab through Hybrid Chromium Bridge |
| `POST /v1/tabs/:id/wait` | Poll DOM + live JS timers until `selector`, `text`, or `url_contains` matches |
| `GET /v1/tabs/:id/frames` | List real fetched child `<iframe>` documents (`src` + `srcdoc`) |
| `POST /v1/profile/save` | Atomically persist cookies, `localStorage`, `IndexedDB`, `CacheStorage`, and history to `--profile-dir` |
| `GET /v1/memory` | Live OS RSS, budget utilization, tier split, interner savings |

---

## Workspace Crates

| Crate | Purpose |
|---|---|
| `nero-core` | Global `Sym` string interner, pure-Rust LZ4 codec, OS RSS monitor, Chrome 134 profiles |
| `nero-dom` | Flat 3-buffer Arena DOM, WHATWG-aligned HTML5 parser, entity decoder, binary snapshot |
| `nero-style` | CSS3/4 selector engine, `calc()`/`min()`/`max()`/`clamp()`, `@media prefers-color-scheme`, Blink UA cascade, SHA-256 cache |
| `nero-layout` | Flexbox Level 1, CSS Grid tracks, inline flow/margin collapsing, tables, `z-index`, rounded/shadowed PNG/SVG + PDF 1.4 |
| `nero-ax` | Chromium `AXTree`, AccName 1.2, deterministic `@ref`s, Readability article reader, gate detection |
| `nero-js` | Live persistent QuickJS-NG ES2023+ sessions, ES Modules, WebCrypto `subtle.digest`, observers, `customElements`, sandboxing |
| `nero-net` | Async TLS 1.3 + HTTP/2 (`h2`), gzip/deflate/br/zstd, RFC 9111 caching (`ETag`/`304`), RFC 6265bis cookies, `ProfileStore`, SSRF policy |
| `nero-fleet` | 3-Tier Hot/Warm/Frozen tab fleet, origin-scoped `localStorage`, bounded `LiveJsSession` LRU, RAM budget enforcer, Chromium bridge |
| `nero-cdp` | Chrome DevTools Protocol v1.3 HTTP + WebSocket server (**17 domains**, Playwright/Puppeteer parity) |
| `nero-mcp` | Native Model Context Protocol server (`stdio` + HTTP JSON-RPC 2.0, **29 agent tools**) |
| `nero-cli` | `nero-browser` binary (`serve`, `mcp`, `bench`, `fetch`, `eval`, `read`, `images`, `img-search`, `search`) + embedded live dashboard |

> **Scope note:** Nero Browser is a headless Rust engine built for agents, automation, and extreme concurrency. It intentionally does not yet include Skia/FreeType/HarfBuzz WebFont/RTL shaping, WebGL/WebGPU, WebRTC, Service Workers, IndexedDB, HTML5 video decoding, or automated CAPTCHA bypassing (use `--chromium-bridge` for rare GPU/WebGL pages).

---

## Examples

- [examples/playwright_connect.mjs](examples/playwright_connect.mjs) — Connect over WebSocket CDP v1.3, inspect AXTree, evaluate JS, check fleet RAM.
- [examples/fleet_1000_tabs.py](examples/fleet_1000_tabs.py) — Spawn 1,000 parsed HTML5 tabs via REST API and transparently thaw frozen tabs.
- [examples/mcp_config.json](examples/mcp_config.json) — Drop-in MCP client config.

---

## License

MIT — see [LICENSE](LICENSE).
