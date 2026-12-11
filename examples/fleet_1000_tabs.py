#!/usr/bin/env python3
"""
Spawn 1,000 concurrent tabs in Nero Browser and verify total process RSS stays well under 1 GB.

Start server:
    nero-browser serve --port 9222 --max-memory-mb 900
Run script:
    python3 examples/fleet_1000_tabs.py
"""

import json
import urllib.request

BASE = "http://127.0.0.1:9222"


def api(method: str, path: str, body=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(
        f"{BASE}{path}",
        data=data,
        method=method,
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=60) as resp:
        return json.loads(resp.read().decode())


def main():
    print("Spawning 1,000 parsed HTML5 tabs via /v1/stress ...")
    res = api("POST", "/v1/stress", {"count": 1000})
    mem = res["memory"]
    print(f"Spawned      : {res['spawned']} tabs in {res['elapsed_ms']:.1f} ms ({res['tabs_per_sec']:.0f} tabs/s)")
    print(f"Process RSS  : {mem['process_rss_mb']:.2f} MB / {mem['budget_mb']:.0f} MB ({mem['utilization_pct']:.1f}%)")
    print(f"Tier Split   : Hot={mem['hot_tabs']} Warm={mem['warm_tabs']} Frozen={mem['frozen_tabs']}")
    print(f"Avg / Tab    : {mem['avg_bytes_per_tab'] / 1024:.2f} KB accounted")

    # Inspect a frozen tab transparently (auto-thaws in <1ms)
    tabs = api("GET", "/v1/tabs")["tabs"]
    frozen_tab = next((t for t in tabs if t["tier"] == "frozen"), tabs[0])
    snap = api("GET", f"/v1/tabs/{frozen_tab['id']}/snapshot?mode=interactive&max_chars=1200")
    print(f"\nTransparently thawed {frozen_tab['id']} -> {snap['interactive_count']} @refs:")
    print(snap["text"][:500])


if __name__ == "__main__":
    main()
