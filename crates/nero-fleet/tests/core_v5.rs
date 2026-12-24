use nero_fleet::{BrowserFleet, FleetConfig};
use nero_net::SecurityPolicy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_v5_server() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let (ct, body) = match path {
                "/embed" => (
                    "text/html",
                    "<html><head><title>Child Frame</title></head><body><p>Inside iframe</p></body></html>",
                ),
                "/sw.js" => (
                    "application/javascript",
                    r#"
                    self.addEventListener('install', (e) => { self.skipWaiting(); });
                    self.addEventListener('activate', (e) => { self.clients.claim(); });
                    self.addEventListener('fetch', (e) => {
                      if (e.request.url.endsWith('/api/sw-hit')) {
                        e.respondWith(new Response(JSON.stringify({ via: 'service-worker' }), {
                          status: 200, headers: { 'content-type': 'application/json' }
                        }));
                      }
                    });
                    self.addEventListener('message', (e) => { self._lastMsg = e.data; });
                    "#,
                ),
                _ => (
                    "text/html",
                    r#"<!DOCTYPE html><html><body>
                      <iframe id="fr" src="/embed"></iframe>
                      <iframe id="sd" srcdoc="<html><head><title>SrcDoc</title></head><body>Hi</body></html>"></iframe>
                      <dialog id="dlg">Modal body</dialog>
                      <details id="det"><summary id="sum">More</summary><p>Hidden</p></details>
                      <template id="tpl"><span>Templated</span></template>
                      <script>window.__v5 = true;</script>
                    </body></html>"#,
                ),
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v5_iframes_service_worker_dialog_details_and_template() {
    let addr = spawn_v5_server().await;
    let fleet = BrowserFleet::new(FleetConfig {
        security_policy: SecurityPolicy {
            block_private_ips: false,
            ..SecurityPolicy::default()
        },
        ..Default::default()
    });
    let url = format!("http://{addr}/");
    let tab = fleet.create_tab(Some(&url), None).await.unwrap();

    // Real fetched child iframe + srcdoc frame
    let frames = fleet.child_frame_docs(&tab.id).unwrap();
    assert_eq!(frames.len(), 2, "expected 2 loaded child frames: {frames:?}");
    assert!(frames.iter().any(|f| f.title == "Child Frame" && f.html.contains("Inside iframe")));
    assert!(frames.iter().any(|f| f.title == "SrcDoc"));

    // Live JS checks: window.frames, contentDocument, postMessage, ServiceWorker fetch interception, dialog/details/template
    let eval = fleet
        .eval_js_async(
            &tab.id,
            r#"(async () => {
              const frameCount = window.frames.length;
              const fr = document.getElementById('fr');
              const frHtml = fr.contentDocument.body.innerHTML;
              let gotPostMsg = '';
              window.addEventListener('message', (e) => { gotPostMsg = e.data; });
              fr.contentWindow.postMessage('from-iframe', '*');
              await Promise.resolve();

              // Service Worker registration & real fetch interception
              const reg = await navigator.serviceWorker.register('/sw.js', { scope: '/' });
              const swResp = await fetch('/api/sw-hit');
              const swJson = await swResp.json();
              const hasCtrl = !!navigator.serviceWorker.controller;
              await reg.unregister();

              // HTML5 <dialog>, <details>/<summary>, <template>
              const dlg = document.getElementById('dlg');
              dlg.showModal();
              const dlgOpen = dlg.open;
              dlg.close('ok-val');
              const dlgClosed = !dlg.open && dlg.returnValue === 'ok-val';

              const det = document.getElementById('det');
              document.getElementById('sum').click();
              const detOpen = det.open;

              const tplText = document.getElementById('tpl').content.cloneNode().textContent;
              return JSON.stringify({
                frameCount, hasIframeText: frHtml.includes('Inside iframe'), gotPostMsg,
                swVia: swJson.via, hasCtrl, dlgOpen, dlgClosed, detOpen, tplText
              });
            })()"#,
            true,
        )
        .await
        .unwrap();
    assert!(eval.exception.is_none(), "v5 eval exc: {:?}", eval.exception);
    let v: serde_json::Value =
        serde_json::from_str(eval.result.value.unwrap().as_str().unwrap()).unwrap();
    assert_eq!(v["frameCount"], 2);
    assert_eq!(v["hasIframeText"], true);
    assert_eq!(v["gotPostMsg"], "from-iframe");
    assert_eq!(v["swVia"], "service-worker");
    assert_eq!(v["hasCtrl"], true);
    assert_eq!(v["dlgOpen"], true);
    assert_eq!(v["dlgClosed"], true);
    assert_eq!(v["detOpen"], true);
    assert_eq!(v["tplText"], "Templated");
}
