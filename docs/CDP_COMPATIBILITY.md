# Chrome DevTools Protocol (CDP v1.3) Compatibility Matrix (`v0.2.0`)

Nero Browser exposes standard Chromium discovery endpoints and WebSocket JSON-RPC 2.0 sessions with **real-time concurrent event streaming** (non-blocking reader + writer tasks so `Fetch.requestPaused` → `Fetch.fulfillRequest` never deadlocks).

## HTTP Discovery Endpoints

| Endpoint | Description |
|---|---|
| `GET /json/version` | Browser version, protocol version (`1.3`), User-Agent, `V8-Version: QuickJS-NG-ES2023`, `webSocketDebuggerUrl` |
| `GET /json` / `GET /json/list` | Open page targets with per-page `webSocketDebuggerUrl` |
| `GET/PUT /json/new?url=...` | Create a new page target |
| `GET /json/close/:id` | Close a target |
| `GET /json/protocol` | Supported CDP domains descriptor |

## WebSocket Endpoints

- Browser-level multiplexing: `ws://127.0.0.1:9222/devtools/browser`
- Direct page session: `ws://127.0.0.1:9222/devtools/page/<tabId>`

## Supported CDP Domains & Methods

| Domain | Supported Methods & Real-Time Events |
|---|---|
| **Browser** | `getVersion`, `getBrowserContexts`, `close` |
| **Target** | `getTargets`, `getTargetInfo`, `createTarget`, `closeTarget`, `attachToTarget`, `setDiscoverTargets`, `setAutoAttach`, `createBrowserContext`, `disposeBrowserContext`, events: `targetCreated`, `targetDestroyed`, `attachedToTarget` |
| **Page** | `enable`, `disable`, `navigate`, `reload`, `goBack`, `goForward`, `getNavigationHistory`, `navigateToHistoryEntry`, `getFrameTree` *(with child `<iframe>`s)*, `getLayoutMetrics`, `setDocumentContent`, `captureScreenshot` *(supports `fullPage`/`captureBeyondViewport`)*, `printToPDF` *(pure-Rust PDF 1.4)*, `addScriptToEvaluateOnNewDocument`, `removeScriptToEvaluateOnNewDocument`, `handleJavaScriptDialog`, `bringToFront`, events: `frameStartedLoading`, `frameNavigated`, `domContentEventFired`, `loadEventFired`, `frameStoppedLoading`, `javascriptDialogOpening` |
| **DOM** | `enable`, `disable`, `getDocument`, `querySelector`, `querySelectorAll`, `getOuterHTML`, `setOuterHTML`, `getAttributes`, `setAttributeValue`, `getBoxModel`, `getNodeForLocation`, `focus`, `removeNode` |
| **DOMSnapshot** | `captureSnapshot` |
| **Accessibility** | `enable`, `disable`, `getFullAXTree`, `getPartialAXTree` |
| **Runtime** | `enable`, `disable`, `evaluate` *(real QuickJS-NG ES2023+ with `awaitPromise`, live `fetch()`/`XHR`)*, `callFunctionOn` *(with arguments)*, `runIfWaitingForDebugger`, events: `executionContextCreated`, `consoleAPICalled`, `exceptionThrown` |
| **Input** | `dispatchMouseEvent` *(single-fire click on `mouseReleased`)*, `dispatchKeyEvent`, `insertText` |
| **Network** | `enable`, `disable`, `setBlockedURLs`, `setCacheDisabled`, `getCookies`, `setCookie`, `deleteCookies`, `clearBrowserCookies`, `setExtraHTTPHeaders`, `setUserAgentOverride`, `getResponseBody` *(keyed by `requestId`, binary `base64Encoded` supported)*, events: `requestWillBeSent`, `responseReceived`, `loadingFinished`, `loadingFailed` |
| **Fetch** | `enable` *(with `patterns` glob + `resourceType`)*, `disable`, `continueRequest`, `failRequest`, `fulfillRequest`, event: `requestPaused` |
| **CSS** | `enable`, `disable`, `getComputedStyleForNode` |
| **Emulation** | `setDeviceMetricsOverride`, `setUserAgentOverride`, `setTimezoneOverride`, `setLocaleOverride` |
| **Storage** | `getCookies`, `setCookies`, `clearDataForOrigin` |
| **Performance** | `enable`, `disable`, `getMetrics` (live RSS, budget, Hot/Warm/Frozen tab counts) |
| **Nero** *(Agent & Security Extension)* | `getMemoryReport`, `bulkCreateTabs`, `freezeTab`, `thawTab`, `freezeIdle`, `getAgentSnapshot`, `act`, `batchAct`, `extract`, `readArticle`, `batchReadArticles`, `search`, `listImages`, `viewImage`, `searchImages`, `checkGate`, `addNetworkRule`, `clearNetworkRules`, `getSecurityPolicy`, `setSecurityPolicy`, `setProxy`, `escalateTab` |
