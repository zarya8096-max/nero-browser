# Production Deployment Guide (`v1.0.0`)

Nero Browser is built to run headless AI agents, scrapers, and automation fleets reliably on low-RAM VPS hosts with minimal ops overhead.

## 1. Docker (Recommended)

```bash
docker build -t nero-browser:1.0.0 .
docker run -d --name nero-browser \
  -p 127.0.0.1:9222:9222 \
  -v nero_profile:/data/profile \
  nero-browser:1.0.0 \
  serve --host 0.0.0.0 --port 9222 \
    --profile-dir /data/profile \
    --block-private-ips \
    --auth-token "$(openssl rand -hex 24)"
```

Health endpoints (exempt from `--auth-token`): `GET /health` and `GET /healthz`.

## 2. Bare-Metal Linux Binary (from GitHub Actions / Releases)

Download `nero-browser-linux-x86_64` from the latest GitHub Release or Actions artifact:

```bash
sudo install -m 0755 nero-browser /usr/local/bin/nero-browser
```

Example systemd unit (`/etc/systemd/system/nero-browser.service`):

```ini
[Unit]
Description=Nero Browser Agent Fleet
After=network-online.target

[Service]
Type=simple
User=nero
ExecStart=/usr/local/bin/nero-browser serve --host 127.0.0.1 --port 9222 --max-memory-mb 0 --max-live-js 48 --profile-dir /var/lib/nero/profile --block-private-ips
Restart=on-failure
RestartSec=3

[Install]
WantedBy=multi-user.target
```

## 3. Hardening Checklist

- Keep `--host 127.0.0.1` behind a reverse proxy or VPN, or require `--auth-token <secret>`.
- Enable `--block-private-ips` whenever untrusted URLs or AI agents drive navigation (blocks loopback, RFC 1918, link-local metadata `169.254.169.254`, and DNS-rebinding redirects).
- Attach `--proxy socks5://...` or `--proxy http://...` when routing traffic through an egress gateway.
- Persist cookies, `localStorage`, `IndexedDB`, `CacheStorage`, and history atomically with `--profile-dir` + `POST /v1/profile/save` (also saved automatically on graceful `SIGINT`).

## 4. Observability

- Prometheus metrics: `GET /metrics` (`nero_process_rss_bytes`, `nero_tabs_by_tier`, `nero_live_js_sessions`, `nero_ws_connections`, `nero_storage_origins`, `nero_interner_bytes_saved_total`).
- Live dashboard: `GET /`.
- Wait helper for dynamic JS pages: `POST /v1/tabs/:id/wait` (`{ "selector": "#ready", "text": "Loaded", "timeout_ms": 5000 }`) or MCP `browser_wait`.

## 5. Hybrid Chromium Escalation

For rare WebGL/video/DRM outliers, run a single headless Chromium worker and pass `--chromium-bridge ws://127.0.0.1:9223/devtools/browser/<id>`.
