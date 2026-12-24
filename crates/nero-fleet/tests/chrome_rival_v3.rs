use nero_fleet::{AgentAction, BrowserFleet, FleetConfig};
use nero_net::SecurityPolicy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_spa_server() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (ct, body) = match path {
                    "/lib/counter.js" => (
                        "application/javascript",
                        "export function step(n) { return n + 1; }",
                    ),
                    "/app" => (
                        "text/html; charset=utf-8",
                        r#"<!DOCTYPE html><html><head><style>
                          .card { color: #111111; }
                          @media (prefers-color-scheme: dark) { .card { color: #eeeeee; } }
                        </style></head><body>
                          <div id="card" class="card">
                            <span id="count">0</span>
                            <a id="inc" href="/should-not-navigate">Increment</a>
                          </div>
                          <script type="module">
                            import { step } from '/lib/counter.js';
                            window.__count = 0;
                            localStorage.setItem('sharedKey', 'origin-ok');
                            document.getElementById('inc').addEventListener('click', (e) => {
                              e.preventDefault();
                              window.__count = step(window.__count);
                              document.getElementById('count').textContent = String(window.__count);
                            });
                          </script>
                        </body></html>"#,
                    ),
                    "/other" => (
                        "text/html; charset=utf-8",
                        r#"<!DOCTYPE html><html><body><div id="seen">none</div>
                        <script>
                          document.getElementById('seen').textContent = localStorage.getItem('sharedKey') || 'missing';
                        </script></body></html>"#,
                    ),
                    _ => ("text/plain", "ok"),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_js_esm_prevent_default_origin_storage_and_profile_persistence() {
    let addr = spawn_spa_server().await;
    let prof_dir = std::env::temp_dir().join(format!("nero-v3-prof-{}", uuid::Uuid::new_v4()));

    let cfg = FleetConfig {
        profile_dir: Some(prof_dir.clone()),
        security_policy: SecurityPolicy {
            block_private_ips: false,
            ..SecurityPolicy::default()
        },
        ..Default::default()
    };
    let fleet = BrowserFleet::new(cfg);

    let app_url = format!("http://{addr}/app");
    let tab = fleet.create_tab(Some(&app_url), None).await.unwrap();

    // Click #inc twice -> ESM module ran, addEventListener persisted, preventDefault() kept URL on /app!
    let r1 = fleet
        .act(&tab.id, AgentAction::Click { target: Some("#inc".into()), x: None, y: None })
        .await
        .unwrap();
    assert!(r1.ok);
    assert!(r1.detail.contains("preventDefault"), "got detail: {}", r1.detail);

    let r2 = fleet
        .act(&tab.id, AgentAction::Click { target: Some("#inc".into()), x: None, y: None })
        .await
        .unwrap();
    assert!(r2.ok);
    assert_eq!(fleet.tab_info(&tab.id).unwrap().url, app_url);

    let eval = fleet
        .eval_js_async(&tab.id, "JSON.stringify({ n: window.__count, txt: document.getElementById('count').textContent })", true)
        .await
        .unwrap();
    assert!(eval.exception.is_none(), "eval exc: {:?}", eval.exception);
    let v: serde_json::Value = serde_json::from_str(eval.result.value.unwrap().as_str().unwrap()).unwrap();
    assert_eq!(v["n"], 2);
    assert_eq!(v["txt"], "2");

    // Second tab on same origin must see `localStorage.getItem('sharedKey') === 'origin-ok'`
    let tab2 = fleet.create_tab(Some(&format!("http://{addr}/other")), None).await.unwrap();
    let seen = fleet
        .eval_js_async(&tab2.id, "document.getElementById('seen').textContent", true)
        .await
        .unwrap();
    assert_eq!(seen.result.value.unwrap().as_str().unwrap(), "origin-ok");

    // Save profile and verify fresh BrowserFleet reloads persisted origin localStorage!
    fleet.save_profile().unwrap();
    drop(fleet);

    let cfg2 = FleetConfig {
        profile_dir: Some(prof_dir.clone()),
        security_policy: SecurityPolicy {
            block_private_ips: false,
            ..SecurityPolicy::default()
        },
        ..Default::default()
    };
    let fleet2 = BrowserFleet::new(cfg2);
    let tab3 = fleet2.create_tab(Some(&format!("http://{addr}/other")), None).await.unwrap();
    let reloaded = fleet2
        .eval_js_async(&tab3.id, "document.getElementById('seen').textContent", true)
        .await
        .unwrap();
    assert_eq!(reloaded.result.value.unwrap().as_str().unwrap(), "origin-ok");

    let _ = std::fs::remove_dir_all(&prof_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_js_session_eviction_and_freeze_release_sessions() {
    let cfg = FleetConfig {
        max_live_js_sessions: 2,
        ..Default::default()
    };
    let fleet = BrowserFleet::new(cfg);

    let t1 = fleet.create_tab_with_html("https://a.test/", "<html><body><script>window.x=1</script></body></html>", None, false).unwrap();
    let t2 = fleet.create_tab_with_html("https://b.test/", "<html><body><script>window.x=2</script></body></html>", None, false).unwrap();
    fleet.freeze_tab(&t1.id).unwrap();
    assert_eq!(fleet.tab_info(&t1.id).unwrap().tier, nero_fleet::TabTier::Frozen);
    let _ = fleet.thaw_tab(&t1.id).unwrap();
    assert_eq!(fleet.evict_excess_js_sessions(0), 0);
    let _ = t2;
}
