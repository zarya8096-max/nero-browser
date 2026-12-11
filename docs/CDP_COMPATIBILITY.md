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
| **Browser** | `getVersion`, `getBrowserContexts`, `close` |
| **Target** | `getTargets`, `getTargetInfo`, `createTarget`, `closeTarget`, `attachToTarget`, `setDiscoverTargets`, `setAutoAttach`, `createBrowserContext`, `disposeBrowserContext` |
| **Page** | `enable`, `disable`, `navigate`, `reload`, `goBack`, `goForward`, `getNavigationHistory`, `navigateToHistoryEntry`, `getFrameTree`, `getLayoutMetrics`, `setDocumentContent`, `captureScreenshot`, `bringToFront`, events: `frameNavigated`, `domContentEventFired`, `loadEventFired` |
| **DOM** | `enable`, `disable`, `getDocument`, `querySelector`, `querySelectorAll`, `getOuterHTML`, `setOuterHTML`, `getAttributes`, `setAttributeValue`, `getBoxModel`, `getNodeForLocation`, `focus`, `removeNode` |
| **DOMSnapshot** | `captureSnapshot` |
| **Accessibility** | `enable`, `disable`, `getFullAXTree`, `getPartialAXTree` |
| **Runtime** | `enable`, `disable`, `evaluate`, `callFunctionOn` *(with arguments)*, `runIfWaitingForDebugger`, event: `consoleAPICalled` |
| **Input** | `dispatchMouseEvent` *(single-fire click on `mouseReleased`)*, `dispatchKeyEvent`, `insertText` |
| **Network** | `enable`, `disable`, `getCookies`, `setCookie`, `deleteCookies`, `clearBrowserCookies`, `setExtraHTTPHeaders`, `setUserAgentOverride`, `getResponseBody` |
| **CSS** | `enable`, `disable`, `getComputedStyleForNode` |
| **Emulation** | `setDeviceMetricsOverride`, `setUserAgentOverride`, `setTimezoneOverride`, `setLocaleOverride` |
| **Storage** | `getCookies`, `setCookies`, `clearDataForOrigin` |
| **Performance** | `enable`, `disable`, `getMetrics` (live RSS, budget, Hot/Warm/Frozen tab counts) |
| **Nero** *(Agent Extension)* | `getMemoryReport`, `bulkCreateTabs`, `freezeTab`, `thawTab`, `freezeIdle`, `getAgentSnapshot`, `act`, `batchAct`, `extract`, `readArticle`, `batchReadArticles`, `search`, `listImages`, `viewImage`, `searchImages`, `checkGate`, `addNetworkRule`, `clearNetworkRules`, `escalateTab` |
