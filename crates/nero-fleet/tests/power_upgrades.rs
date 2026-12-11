use nero_dom::NodeId;
use nero_fleet::{AgentAction, BrowserFleet, FleetConfig, TabTier};
use nero_net::{ResourceRule, RuleAction};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn real_tcp_post_form_submission_redirects_cookies_and_disabled_exclusions() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("GET");
            let path = parts.next().unwrap_or("/");

            let resp = if path == "/form" {
                concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Content-Type: text/html\r\n",
                    "Set-Cookie: sid=old; Path=/submit; Max-Age=3600\r\n\r\n",
                    "<html><head><title>Login Form</title></head><body>",
                    "<form action='/submit' method='POST'>",
                    "<input type='text' name='user' value='ali'>",
                    "<input type='text' name='ignored_dis' value='bad' disabled>",
                    "<input type='checkbox' id='agree' name='agree'>",
                    "<label for='agree'>I agree</label>",
                    "<input type='checkbox' name='unchecked_cb' value='no'>",
                    "<input type='radio' name='plan' value='free' checked>",
                    "<input type='radio' name='plan' value='pro'>",
                    "<button type='submit' id='go'>Send</button>",
                    "</form></body></html>"
                )
                .to_string()
            } else if path == "/submit" && method == "POST" {
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                assert!(req.to_ascii_lowercase().contains("cookie: sid=old"));
                assert!(body.contains("user=ali"));
                assert!(body.contains("agree=on"));
                assert!(body.contains("plan=free"));
                assert!(!body.contains("ignored_dis"));
                assert!(!body.contains("unchecked_cb"));
                // 303 See Other must redirect to GET without forwarding POST body or Content-Type,
                // and Expires in past must delete `sid` cookie!
                "HTTP/1.1 303 See Other\r\nLocation: /done\r\nSet-Cookie: sid=; Path=/submit; Expires=Thu, 01 Jan 1970 00:00:00 GMT\r\n\r\n"
                    .to_string()
            } else {
                // /done must receive GET with no content-type header
                assert_eq!(method, "GET");
                assert!(!req.to_ascii_lowercase().contains("content-type:"));
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<html><head><title>Done</title></head><body><h1>Submitted OK</h1></body></html>".to_string()
            };
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let fleet = BrowserFleet::new(FleetConfig::default());
    let tab = fleet
        .create_tab(Some(&format!("http://{addr}/form")), None)
        .await
        .unwrap();

    // Clicking <label for="agree"> must toggle the associated checkbox, then submit POST form!
    let batch = fleet
        .batch_act(
            &tab.id,
            vec![
                AgentAction::Click {
                    target: Some("label[for='agree']".into()),
                    x: None,
                    y: None,
                },
                AgentAction::Click {
                    target: Some("#go".into()),
                    x: None,
                    y: None,
                },
            ],
            true,
        )
        .await
        .unwrap();
    assert!(batch.ok);
    assert_eq!(batch.tab.title, "Done");
    assert_eq!(batch.tab.url, format!("http://{addr}/done"));

    // Cookie `sid` must be deleted due to past Expires header
    let cookies = fleet.get_cookies(Some(&tab.id), None).unwrap();
    assert!(!cookies.iter().any(|c| c.name == "sid"));

    // Go back & forward through navigation history without corrupting entries
    let back = fleet.go_back(&tab.id).await.unwrap().unwrap();
    assert_eq!(back.title, "Login Form");
    let fwd = fleet.go_forward(&tab.id).await.unwrap().unwrap();
    assert_eq!(fwd.title, "Done");

    server.abort();
}

#[tokio::test]
async fn js_power_upgrades_sandbox_utf16_dom_and_url_search_params() {
    let fleet = BrowserFleet::new(FleetConfig::default());
    let html = r#"<html><body>
      <div id="wrap" data-role="card"><p id="p1" class="lead item">One</p><span id="p2">Two</span></div>
    </body></html>"#;
    let tab = fleet
        .create_tab_with_html("https://power.nero.local/?q=nero&tag=rust&tag=fast", html, None, false)
        .unwrap();

    let res = fleet
        .eval_js(
            &tab.id,
            r#"
            const u = new URL('https://example.org/search?lang=fa&q=تخت');
            u.searchParams.append('q', 'جمشید');
            u.searchParams.set('page', '2');
            const qs = u.searchParams.toString();

            const p1 = document.getElementById('p1');
            const wrap = document.getElementById('wrap');
            const isMatch = p1.matches('div#wrap > p.lead');
            const closestId = p1.closest('[data-role="card"]').id;
            const doesContain = wrap.contains(p1);
            p1.insertAdjacentHTML('afterend', '<b id="ins">Mid</b>');
            document.getElementById('p2').outerHTML = '<em id="p2new">Replaced</em>';

            // UTF-16 indexOf on Persian text
            const fa = "سلام دنیا";
            const idx = fa.indexOf("دنیا");

            // Set/Map for..of + Array/String/Object expansions
            const s = new Set([10, 20]);
            const seen = [];
            for (const x of s) { seen.push(x); }
            const flatArr = [1, [2, [3]]].flat(2);
            const sorted = [10, 2, 30].sort((a, b) => a - b);
            const obj = Object.fromEntries([['k1', 'v1'], ['k2', 2]]);
            const padded = "7".padStart(3, "0") + "-" + "ha".repeat(2);

            JSON.stringify({
                qs,
                qAll: u.searchParams.getAll('q'),
                isMatch,
                closestId,
                doesContain,
                insHtml: wrap.innerHTML,
                idx,
                seen,
                flatArr,
                sorted,
                obj,
                padded,
                hasFirst: wrap.firstElementChild.id,
                hasLast: wrap.lastElementChild.id,
                errMsg: new TypeError('bad').name
            });
            "#,
        )
        .unwrap();

    assert!(res.exception.is_none(), "JS exception: {:?}", res.exception);
    let parsed: serde_json::Value =
        serde_json::from_str(res.result.value.unwrap().as_str().unwrap()).unwrap();
    assert_eq!(parsed["isMatch"], true);
    assert_eq!(parsed["closestId"], "wrap");
    assert_eq!(parsed["doesContain"], true);
    assert_eq!(parsed["idx"], 5);
    assert_eq!(parsed["seen"], serde_json::json!([10, 20]));
    assert_eq!(parsed["flatArr"], serde_json::json!([1, 2, 3]));
    assert_eq!(parsed["sorted"], serde_json::json!([2, 10, 30]));
    assert_eq!(parsed["obj"]["k1"], "v1");
    assert_eq!(parsed["padded"], "007-haha");
    assert_eq!(parsed["hasFirst"], "p1");
    assert_eq!(parsed["hasLast"], "p2new");
    assert_eq!(parsed["errMsg"], "TypeError");
    assert!(parsed["insHtml"].as_str().unwrap().contains("<b id=\"ins\">Mid</b>"));
    assert!(parsed["insHtml"].as_str().unwrap().contains("<em id=\"p2new\">Replaced</em>"));

    // Hostile step-budget exhaustion MUST NOT be catchable inside try/catch!
    let hostile = fleet
        .eval_js(&tab.id, "try { while (true) {} } catch (e) { 'escaped'; }")
        .unwrap();
    assert!(hostile.exception.is_some());
    assert!(hostile.exception.unwrap().contains("step budget"));

    // Fleet outerHTML fix verification directly via BrowserFleet API
    let p1_node = fleet.query_selector(&tab.id, NodeId::DOCUMENT, "#ins").unwrap().unwrap();
    fleet.set_outer_html(&tab.id, p1_node, "<u id='u1'>ReplacedViaApi</u>").unwrap();
    let check_u = fleet.query_selector(&tab.id, NodeId::DOCUMENT, "#u1").unwrap();
    assert!(check_u.is_some());
}

#[tokio::test]
async fn javascript_links_onclick_nav_fleet_web_search_and_network_rules() {
    let fleet = BrowserFleet::new(FleetConfig::default());

    // Add Frozen tabs with Persian & English content and verify fleet search keeps them frozen
    let t_en = fleet
        .create_tab_with_html(
            "https://docs.nero.local/rust",
            "<html><head><title>Rust Async Guide</title></head><body><p>Tokio powers ultra-fast async I/O in Rust browsers.</p></body></html>",
            None,
            true,
        )
        .unwrap();
    let t_fa = fleet
        .create_tab_with_html(
            "https://docs.nero.local/fa",
            "<html><head><title>معماری تخت جمشید</title></head><body><p>تخت جمشید یادگار باشکوه دوران هخامنشی است.</p></body></html>",
            None,
            true,
        )
        .unwrap();
    assert_eq!(t_en.tier, TabTier::Frozen);
    assert_eq!(t_fa.tier, TabTier::Frozen);

    let hits = fleet.search_web("تخت جمشید", 5, "fleet", None).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "معماری تخت جمشید");
    // Frozen tab must stay Frozen after search
    assert_eq!(fleet.tab_info(&t_fa.id).unwrap().tier, TabTier::Frozen);

    // Network interception Mock + Clear rules + javascript:/onclick navigation
    fleet.add_network_rule(ResourceRule {
        url_substring: "mocked.nero.local".into(),
        action: RuleAction::Mock {
            status: 200,
            content_type: "text/html".into(),
            body: "<html><head><title>Mocked Target</title></head><body><p>Arrived cleanly</p></body></html>".into(),
        },
    });
    assert_eq!(fleet.list_network_rules().len(), 1);

    let nav_tab = fleet
        .create_tab_with_html(
            "https://app.nero.local/start",
            "<html><body><a id='jslink' href=\"javascript:location.href='https://mocked.nero.local/next'\">GoJS</a></body></html>",
            None,
            false,
        )
        .unwrap();
    let act_res = fleet
        .act(
            &nav_tab.id,
            AgentAction::Click {
                target: Some("#jslink".into()),
                x: None,
                y: None,
            },
        )
        .await
        .unwrap();
    assert!(act_res.ok);
    assert_eq!(fleet.tab_info(&nav_tab.id).unwrap().title, "Mocked Target");

    fleet.clear_network_rules();
    assert!(fleet.list_network_rules().is_empty());
}
