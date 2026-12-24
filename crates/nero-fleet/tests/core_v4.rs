use futures_util::{SinkExt, StreamExt};
use nero_fleet::{BrowserFleet, FleetConfig};
use nero_net::SecurityPolicy;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

async fn spawn_ws_echo_server() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            if let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await {
                while let Some(Ok(msg)) = ws.next().await {
                    if let Message::Text(t) = msg {
                        let _ = ws.send(Message::Text(format!("echo:{t}"))).await;
                    } else if matches!(msg, Message::Close(_)) {
                        break;
                    }
                }
            }
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v4_profile_persists_indexed_db_and_cache_storage() {
    let prof_dir = std::env::temp_dir().join(format!("nero-v4-prof-{}", uuid::Uuid::new_v4()));
    let cfg = FleetConfig {
        profile_dir: Some(prof_dir.clone()),
        security_policy: SecurityPolicy {
            block_private_ips: false,
            ..SecurityPolicy::default()
        },
        ..Default::default()
    };
    let fleet = BrowserFleet::new(cfg);

    let html = r#"<!DOCTYPE html><html><body><script>window.__boot = true;</script></body></html>"#;
    let tab = fleet
        .create_tab_with_html("https://vault.test/", html, None, false)
        .unwrap();
    let _ = tab;

    // Seed IndexedDB and CacheStorage via navigate against a local HTTP server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((mut s, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let body = "<html><body><script>window.__ready=true;</script></body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        }
    });

    let app_url = format!("http://{addr}/");
    let t1 = fleet.create_tab(Some(&app_url), None).await.unwrap();
    let write_res = fleet
        .eval_js_async(
            &t1.id,
            r#"(async () => {
              await new Promise((res) => {
                const r = indexedDB.open('notes', 2);
                r.onupgradeneeded = () => r.result.createObjectStore('items', { keyPath: 'id' });
                r.onsuccess = () => {
                  r.result.transaction('items', 'readwrite').objectStore('items').put({ id: '1', text: 'persisted-idb' }).onsuccess = () => res();
                };
              });
              const c = await caches.open('static-v1');
              await c.put('/hello', new Response('persisted-cache'));
              return 'saved';
            })()"#,
            true,
        )
        .await
        .unwrap();
    assert!(write_res.exception.is_none(), "exc: {:?}", write_res.exception);
    assert_eq!(write_res.result.value.unwrap().as_str().unwrap(), "saved");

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
    let t2 = fleet2.create_tab(Some(&app_url), None).await.unwrap();
    let read_res = fleet2
        .eval_js_async(
            &t2.id,
            r#"(async () => {
              const idbTxt = await new Promise((res) => {
                const r = indexedDB.open('notes', 2);
                r.onsuccess = () => {
                  r.result.transaction('items').objectStore('items').get('1').onsuccess = (ev) => res(ev.target.result && ev.target.result.text);
                };
              });
              const c = await caches.open('static-v1');
              const cacheTxt = await (await c.match('/hello')).text();
              return JSON.stringify({ idbTxt, cacheTxt });
            })()"#,
            true,
        )
        .await
        .unwrap();
    assert!(read_res.exception.is_none(), "exc2: {:?}", read_res.exception);
    let v: serde_json::Value =
        serde_json::from_str(read_res.result.value.unwrap().as_str().unwrap()).unwrap();
    assert_eq!(v["idbTxt"], "persisted-idb");
    assert_eq!(v["cacheTxt"], "persisted-cache");

    let _ = std::fs::remove_dir_all(&prof_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v4_live_websocket_hub_echo_roundtrip() {
    let addr = spawn_ws_echo_server().await;
    let fleet = BrowserFleet::new(FleetConfig {
        security_policy: SecurityPolicy {
            block_private_ips: false,
            ..SecurityPolicy::default()
        },
        ..Default::default()
    });
    let policy = fleet.security_policy();
    let handle = tokio::runtime::Handle::current();
    let ws_url = format!("ws://{addr}/ws");
    let id = fleet.ws_hub.open(&ws_url, &policy, &handle).unwrap();

    let mut opened = false;
    for _ in 0..40 {
        let st = fleet.ws_hub.poll(id);
        if st.ready_state == 1 {
            opened = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(opened, "WebSocket failed to reach OPEN state");
    fleet.ws_hub.send(id, "nero-v4", false).unwrap();

    let mut echoed = None;
    for _ in 0..40 {
        let st = fleet.ws_hub.poll(id);
        if let Some(msg) = st.messages.into_iter().next() {
            echoed = Some(msg.data);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(echoed.as_deref(), Some("echo:nero-v4"));
    fleet.ws_hub.close(id);
}
