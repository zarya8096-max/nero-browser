# Chrome DevTools Protocol (CDP v1.3) Compatibility Matrix (`v1.0.0`)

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
| **Browser** | `getVersion` *(`@nero-browser-1.0.0`)*, `getBrowserContexts`, `getWindowForTarget`, `close` |
| **Target** | `getTargets`, `getTargetInfo`, `createTarget`, `closeTarget`, `activateTarget`, `attachToTarget`, `detachFromTarget`, `setDiscoverTargets`, `setAutoAttach` *(`flatten: true` with `sessionId`)*, `createBrowserContext`, `disposeBrowserContext`, events: `targetCreated`, `targetDestroyed`, `attachedToTarget` |
| **Page** | `enable`, `disable`, `navigate`, `reload`, `goBack`, `goForward`, `getNavigationHistory`, `navigateToHistoryEntry`, `getFrameTree` *(with child `<iframe>`s)*, `getResourceTree`, `getAppManifest`, `setBypassCSP`, `createIsolatedWorld`, `getLayoutMetrics`, `setDocumentContent`, `setLifecycleEventsEnabled`, `captureScreenshot` *(supports `fullPage`/`captureBeyondViewport`, rounded/shadowed PNG & SVG)*, `printToPDF` *(pure-Rust PDF 1.4 with Courier `<pre>`, tables, rules, `Page X of Y` footer)*, `addScriptToEvaluateOnNewDocument`, `removeScriptToEvaluateOnNewDocument`, `handleJavaScriptDialog`, `bringToFront`, events: `frameStartedLoading`, `frameNavigated`, `domContentEventFired`, `loadEventFired`, `frameStoppedLoading`, `javascriptDialogOpening` |
| **DOM** | `enable`, `disable`, `getDocument`, `getFlattenedDocument`, `querySelector`, `querySelectorAll`, `getOuterHTML`, `setOuterHTML`, `getAttributes`, `setAttributeValue`, `getBoxModel`, `getContentQuads`, `scrollIntoViewIfNeeded`, `resolveNode`, `getNodeForLocation`, `focus`, `removeNode` |
| **DOMSnapshot** | `captureSnapshot` |
| **Accessibility** | `enable`, `disable`, `getFullAXTree`, `getPartialAXTree` |
| **Runtime** | `enable`, `disable`, `evaluate` *(persistent QuickJS-NG ES2023+ `LiveJsSession` with ES Modules, `IndexedDB`, `CacheStorage`, `WebSocket`, `EventSource`, `BroadcastChannel`, `ring` WebCrypto `digest`/`HMAC`/`AES-GCM`)*, `compileScript`, `runScript`, `callFunctionOn` *(with arguments)*, `getProperties`, `releaseObject`, `addBinding`, `removeBinding`, `runIfWaitingForDebugger`, events: `executionContextCreated`, `consoleAPICalled`, `exceptionThrown`, `bindingCalled` |
| **Input** | `dispatchMouseEvent` *(single-fire click on `mouseReleased`, honors live `event.preventDefault()`)*, `dispatchKeyEvent`, `insertText` |
| **Network** | `enable`, `disable`, `setBlockedURLs`, `setCacheDisabled`, `emulateNetworkConditions`, `getCookies`, `getAllCookies`, `setCookie`, `deleteCookies`, `clearBrowserCookies`, `setExtraHTTPHeaders`, `setUserAgentOverride`, `getResponseBody` *(keyed by `requestId`, binary `base64Encoded` supported)*, events: `requestWillBeSent`, `responseReceived`, `loadingFinished`, `loadingFailed` |
| **Fetch** | `enable` *(with `patterns` glob + `resourceType`)*, `disable`, `continueRequest`, `failRequest`, `fulfillRequest`, event: `requestPaused` |
| **CSS** | `enable`, `disable`, `getComputedStyleForNode` *(incl. `--*` custom properties, `aspect-ratio`, `content`, `overflow`)*, `getMatchedStylesForNode`, `getInlineStylesForNode` |
| **Emulation** | `setDeviceMetricsOverride`, `setEmulatedMedia` *(`prefers-color-scheme`, `print`/`screen`)*, `setUserAgentOverride`, `setTimezoneOverride`, `setLocaleOverride` |
| **Storage** | `getCookies`, `setCookies`, `getUsageAndQuota` *(localStorage + IndexedDB + CacheStorage)*, `clearDataForOrigin` |
| **Log** | `enable`, `disable` |
| **Security** | `enable`, `disable` |
| **Performance** | `enable`, `disable`, `getMetrics` (live RSS, budget, Hot/Warm/Frozen tab counts) |
| **Nero** *(Agent & Security Extension)* | `getMemoryReport`, `bulkCreateTabs`, `freezeTab`, `thawTab`, `freezeIdle`, `getAgentSnapshot`, `act`, `batchAct`, `waitFor`, `getFrames`, `extract`, `readArticle`, `batchReadArticles`, `search`, `listImages`, `viewImage`, `searchImages`, `checkGate`, `addNetworkRule`, `clearNetworkRules`, `getSecurityPolicy`, `setSecurityPolicy`, `setProxy`, `saveProfile`, `escalateTab` |
