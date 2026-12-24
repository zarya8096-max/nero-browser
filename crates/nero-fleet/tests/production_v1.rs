use nero_fleet::{BrowserFleet, FleetConfig};
use nero_net::{CookieJar, FetchRequest, HttpClient, SecurityPolicy};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v1_wait_for_polls_live_js_timers_until_selector_and_text_match() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let body = r#"<!DOCTYPE html><html><body>
              <div id="status">Loading...</div>
              <script>
                setTimeout(() => {
                  const el = document.getElementById('status');
                  el.textContent = 'Ready!';
                  const badge = document.createElement('span');
                  badge.id = 'done';
                  badge.textContent = 'OK';
                  document.body.appendChild(badge);
                }, 50);
              </script>
            </body></html>"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });

    let fleet = BrowserFleet::new(FleetConfig {
        security_policy: SecurityPolicy {
            block_private_ips: false,
            ..SecurityPolicy::default()
        },
        ..Default::default()
    });
    let tab = fleet.create_tab(Some(&format!("http://{addr}/")), None).await.unwrap();
    let ok = fleet
        .wait_for(&tab.id, Some("#done"), Some("Ready!"), Some("/"), 2000, 50)
        .await
        .unwrap();
    assert!(ok, "wait_for should match #done and Ready!");
    let miss = fleet
        .wait_for(&tab.id, Some("#never-exists"), None, None, 120, 40)
        .await
        .unwrap();
    assert!(!miss, "wait_for should return false on timeout");
    assert_eq!(fleet.live_js_session_count(), 1);
}

#[tokio::test]
async fn v1_http_client_retries_idempotent_get_on_503() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);
    tokio::spawn(async move {
        for i in 0..2 {
            if let Ok((mut s, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::Relaxed);
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let resp = if i == 0 {
                    "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                let _ = s.write_all(resp.as_bytes()).await;
            }
        }
    });

    let client = HttpClient::new();
    client.set_security_policy(SecurityPolicy {
        block_private_ips: false,
        ..SecurityPolicy::default()
    });
    let req = FetchRequest::get(format!("http://{addr}/flaky"));
    let resp = client
        .fetch(&req, &nero_core::BrowserProfile::default(), &CookieJar::new(), &[])
        .await
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), "ok");
    assert_eq!(hits.load(Ordering::Relaxed), 2);
}
