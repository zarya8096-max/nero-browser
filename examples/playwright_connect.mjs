/**
 * Connect Playwright or any CDP v1.3 client directly to Nero Browser.
 *
 * Start Nero Browser first:
 *   nero-browser serve --port 9222 --max-memory-mb 900
 *
 * Then run:
 *   node examples/playwright_connect.mjs
 */

const BASE = process.env.NERO_URL || "http://127.0.0.1:9222";

async function main() {
  // 1. Standard Chrome DevTools discovery endpoint
  const version = await (await fetch(`${BASE}/json/version`)).json();
  console.log("Connected to:", version);

  // 2. Create a page target via standard CDP HTTP endpoint
  const target = await (await fetch(`${BASE}/json/new?url=about:nero`)).json();
  console.log("Created target:", target);

  // 3. Connect over WebSocket CDP directly (Node 22+ built-in WebSocket)
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve) => ws.addEventListener("open", resolve));

  let seq = 1;
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = seq++;
      const onMsg = (ev) => {
        const msg = JSON.parse(ev.data);
        if (msg.id === id) {
          ws.removeEventListener("message", onMsg);
          msg.error ? reject(new Error(msg.error.message)) : resolve(msg.result);
        }
      };
      ws.addEventListener("message", onMsg);
      ws.send(JSON.stringify({ id, method, params }));
    });

  await send("Page.enable");
  await send("DOM.enable");
  await send("Accessibility.enable");

  const ax = await send("Accessibility.getFullAXTree");
  console.log("Chromium AXTree nodes:", ax.nodes.length);

  const evalRes = await send("Runtime.evaluate", {
    expression: "JSON.stringify({ title: document.title, ua: navigator.userAgent, wd: navigator.webdriver })",
  });
  console.log("JS Evaluation:", evalRes.result.value);

  const mem = await send("Nero.getMemoryReport");
  console.log("Fleet RAM:", `${mem.process_rss_mb.toFixed(2)} MB / ${mem.budget_mb} MB`);

  ws.close();
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
