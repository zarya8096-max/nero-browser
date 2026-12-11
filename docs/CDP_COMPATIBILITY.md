# Chrome DevTools Protocol (CDP v1.3) Compatibility Matrix

Nero Browser exposes standard Chromium discovery endpoints and WebSocket JSON-RPC 2.0 sessions so existing tooling (Playwright, Puppeteer, Browser-Use, Stagehand, custom CDP agents) can connect out of the box.

## HTTP Discovery Endpoints

| Endpoint | Description |
|---|---|
| `GET /json/version` | Browser version, protocol version (`1.3`), User-Agent, `webSocketDebuggerUrl` |
| `GET /json` / `GET /json/list` | Open page targets with per-page `webSocketDebuggerUrl` |
| `GET/PUT /json/new?url=...` | Create a new page target |
| `GET /json/close/:id` | Close a target |
| `GET /json/protocol` | Supported CDP domains descriptor |

## WebSocket Endpoints

- Browser-level multiplexing: `ws://127.0.0.1:9222/devtools/browser`
- Direct page session: `ws://127.0.0.1:9222/devtools/page/<tabId>`

## Supported CDP Domains & Methods

| Domain | Supported Methods & Events |
|---|---|
| **Browser** | `getVersion`, `close` |
| **Target** | `getTargets`, `createTarget`, `closeTarget`, `attachToTarget`, `setDiscoverTargets`, `setAutoAttach`, `createBrowserContext`, `disposeBrowserContext` |
| **Page** | `enable`, `disable`, `navigate`, `reload`, `getNavigationHistory`, `navigateToHistoryEntry`, `getFrameTree`, `setDocumentContent`, `captureScreenshot`, `bringToFront`, events: `frameNavigated`, `domContentEventFired`, `loadEventFired` |
| **DOM** | `enable`, `disable`, `getDocument`, `querySelector`, `querySelectorAll`, `getOuterHTML`, `setOuterHTML`, `getAttributes`, `setAttributeValue`, `getBoxModel`, `focus`, `removeNode` |
| **DOMSnapshot** | `captureSnapshot` |
| **Accessibility** | `enable`, `disable`, `getFullAXTree`, `getPartialAXTree` |
| **Runtime** | `enable`, `disable`, `evaluate`, `callFunctionOn`, `runIfWaitingForDebugger`, event: `consoleAPICalled` |
| **Input** | `dispatchMouseEvent`, `dispatchKeyEvent`, `insertText` |
| **Network** | `enable`, `disable`, `getCookies`, `setCookie`, `deleteCookies`, `clearBrowserCookies`, `setExtraHTTPHeaders`, `setUserAgentOverride`, `getResponseBody` |
| **CSS** | `enable`, `disable`, `getComputedStyleForNode` |
| **Emulation** | `setDeviceMetricsOverride`, `setUserAgentOverride`, `setTimezoneOverride`, `setLocaleOverride` |
| **Storage** | `getCookies`, `setCookies`, `clearDataForOrigin` |
| **Performance** | `enable`, `disable`, `getMetrics` (live RSS, budget, Hot/Warm/Frozen tab counts) |
| **Nero** *(Agent Extension)* | `getMemoryReport`, `bulkCreateTabs`, `freezeTab`, `thawTab`, `freezeIdle`, `getAgentSnapshot`, `act`, `extract`, `readArticle`, `batchReadArticles`, `listImages`, `viewImage`, `searchImages`, `checkGate`, `escalateTab` |
