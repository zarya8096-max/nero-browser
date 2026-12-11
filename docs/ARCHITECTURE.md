# Nero Browser Architecture

Nero Browser is built from first principles in Rust to solve a fundamental problem for autonomous AI agents, crawlers, and testing fleets: **Chromium delivers rich semantic web intelligence (DOM, CSS layout, Accessibility Tree, JavaScript, CDP), but consumes 150–400 MB per tab**, making 1,000+ concurrent tabs impossible on a single machine.

Nero Browser achieves **thousands of open tabs strictly under 1 GB RAM** while preserving Chromium-grade APIs, telemetry, and interoperability.

## 1. The 5 Memory-Density Pillars

### Pillar 1: Global Lock-Free String Interning (`nero-core`)
Every tag name (`div`, `a`, `span`, `input`), attribute name (`class`, `href`, `id`, `aria-label`), and repeated token is interned into a single global `Sym(u32)` table (4 bytes) shared across **all open tabs**. Top ~150 HTML & ARIA symbols are pre-interned as compile-time constants (`sym::DIV`, `sym::A`, `sym::HREF`), eliminating millions of duplicate heap `String` allocations across a 5,000-tab fleet.

### Pillar 2: Flat Arena DOM (`nero-dom`)
Instead of allocating pointer-heavy `Rc<RefCell<Node>>` trees with per-node `HashMap<String, String>` attributes and per-text-node `String` allocations, every parsed HTML5 document lives in **3 contiguous allocations**:
- `nodes: Vec<Node>` (48 bytes per node, indexed by 4-byte `NodeId`)
- `attrs: Vec<Attr>` (12 bytes per attribute: 4-byte `Sym` + 8-byte text-slab span)
- `text_slab: String` (one contiguous UTF-8 buffer for all text & attribute values)

Result: zero pointer chasing, high CPU cache locality, ~25–50 KB per unpacked page, and instant serialization.

### Pillar 3: 3-Tier Tab Memory Lifecycle + Hard Budget Controller (`nero-fleet`)

```
                    +------------------------------------------+
                    |         MemoryBudget Controller          |
                    |  Live OS RSS (/proc/self/statm) + Tab    |
                    |  Accounting  ->  Hard Ceiling (< 1 GB)   |
                    +------------------------------------------+
                                         |
            +----------------------------+----------------------------+
            v                            v                            v
   +------------------+         +------------------+         +------------------+
   |   TIER 0: HOT    |   LRU   |   TIER 1: WARM   |   LZ4   |  TIER 2: FROZEN  |
   |  (<= 64 tabs)    | ------> |  (<= 512 tabs)   | ------> |  (10,000+ tabs)  |
   |                  |         |                  |         |                  |
   | Arena DOM        |         | Arena DOM only   |         | Single LZ4       |
   | + StyleTree      |         | (Style/Layout/AX |         | Box<[u8]> block  |
   | + LayoutTree     | <------ |  evicted, rebuilt| <------ | ~3–12 KB / tab   |
   | + AXTree + @refs | on-call |  lazily on read) |  <1 ms  | Auto-thaws on    |
   | (~80–200 KB/tab) |         | (~25–60 KB/tab)  |  thaw   | any API/CDP call |
   +------------------+         +------------------+         +------------------+
                                                                      |
                                                              Optional Escalation
                                                                      v
                                                             +------------------+
                                                             | TIER 3: BLINK    |
                                                             | Chromium Bridge  |
                                                             | (WebGL/Canvas)   |
                                                             +------------------+
```

### Pillar 4: Zero-Idle-RAM Pooled JavaScript (`nero-js`)
In Chromium, every tab holds a multi-megabyte V8 isolate even when sitting idle. In Nero Browser, `nero-js` attaches a lightweight sandboxed ECMAScript + Chromium DOM/BOM runtime **only during script execution or `Runtime.evaluate`**, mutating the flat `Document` and persisting `localStorage`, `sessionStorage`, cookies, and console logs directly onto the tab before dropping the JS heap completely (**0 bytes idle JS RAM per tab**).

### Pillar 5: Content-Addressable Shared Caches (`nero-style` & `nero-net`)
- **Shared Stylesheet Cache**: Inline `<style>` and external CSS sheets are hashed with SHA-256 and stored **once** as `Arc<Stylesheet>` shared across all tabs.
- **Shared Resource Cache**: Immutable GET subresources are deduplicated across the entire fleet.

## 2. Crate Dependency Graph

```
nero-cli (serve / mcp / bench / fetch / eval)
 ├── nero-cdp (CDP v1.3 HTTP + WebSocket over 14 domains)
 ├── nero-mcp (Model Context Protocol over stdio & HTTP)
 └── nero-fleet (3-Tier Tab Engine, BrowserContexts, LRU Budget, Chromium Bridge)
      ├── nero-net (Async TLS 1.3 + HTTP/1.1, Chrome 134 headers, RFC 6265 cookies, gzip/deflate)
      ├── nero-js (Sandboxed ES + Live DOM/BOM engine)
      ├── nero-ax (Chromium AXTree, AccName 1.2, @refs, Markdown/JSON-LD/OG/Form/Table extractors)
      ├── nero-layout (Headless Box Model, Hit-Testing, Pure-Rust PNG & SVG renderer)
      ├── nero-style (CSS3/4 Parser, Selectors, Blink UA Cascade, Shared SHA-256 Cache)
      ├── nero-dom (Flat Arena DOM, HTML5 Parser, Entities, Binary Snapshot)
      └── nero-core (Global String Interner, Pure-Rust LZ4, OS RSS Monitor, Chrome Profiles)
```
