(() => {
  "use strict";
  const __mutatingOps = new Set(["setAttr", "removeAttr", "setText", "setInnerHTML", "setOuterHTML", "insertAdjacentHTML", "appendChild", "removeChild", "detach", "docWrite"]);
  let __mutScheduled = false;
  const __call = (op, args) => {
    const res = JSON.parse(globalThis.__neroCall(op, JSON.stringify(args || {})));
    if (__mutatingOps.has(op) && __observers.size > 0 && !__mutScheduled) {
      __mutScheduled = true;
      Promise.resolve().then(() => {
        __mutScheduled = false;
        if (globalThis.__neroFlushMutations) globalThis.__neroFlushMutations();
      });
    }
    return res;
  };
  const __env = __call("env");

  const __nodeCache = new Map();
  const __listeners = new Map(); // key: nodeId (or -1 window, -2 document) -> Map<type, [{fn, once}]>
  const __observers = new Set();
  const __timers = [];
  let __nextTimerId = 1;
  const __clearedTimers = new Set();
  let __docReadyState = "loading";

  function __getListenerMap(targetKey) {
    let m = __listeners.get(targetKey);
    if (!m) { m = new Map(); __listeners.set(targetKey, m); }
    return m;
  }

  function __addListener(targetKey, type, fn, opts) {
    if (typeof fn !== "function") return;
    const m = __getListenerMap(targetKey);
    let arr = m.get(type);
    if (!arr) { arr = []; m.set(type, arr); }
    const once = !!(opts && typeof opts === "object" ? opts.once : false);
    if (!arr.some(e => e.fn === fn && e.once === once)) {
      arr.push({ fn, once });
    }
  }

  function __removeListener(targetKey, type, fn) {
    const m = __listeners.get(targetKey);
    if (!m) return;
    const arr = m.get(type);
    if (!arr) return;
    m.set(type, arr.filter(e => e.fn !== fn));
  }

  function __fireSingle(targetKey, targetObj, ev) {
    const m = __listeners.get(targetKey);
    if (!m) return;
    const arr = m.get(ev.type);
    if (!arr || arr.length === 0) return;
    const snapshot = arr.slice();
    const keep = [];
    for (const item of snapshot) {
      if (!item.once) keep.push(item);
      if (ev._immediateStopped) continue;
      ev.currentTarget = targetObj;
      try {
        item.fn.call(targetObj, ev);
      } catch (e) {
        __call("console", { level: "error", text: String(e && e.stack || e) });
      }
    }
    m.set(ev.type, keep);
  }

  // ---------- Base64 Bytes Helpers ----------
  const __b64Chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  function __bytesToBase64(bytes) {
    let out = "";
    for (let i = 0; i < bytes.length; i += 3) {
      const a = bytes[i];
      const b = i + 1 < bytes.length ? bytes[i + 1] : 0;
      const c = i + 2 < bytes.length ? bytes[i + 2] : 0;
      const triple = (a << 16) | (b << 8) | c;
      out += __b64Chars[(triple >> 18) & 63];
      out += __b64Chars[(triple >> 12) & 63];
      out += i + 1 < bytes.length ? __b64Chars[(triple >> 6) & 63] : "=";
      out += i + 2 < bytes.length ? __b64Chars[triple & 63] : "=";
    }
    return out;
  }

  function __base64ToBytes(b64) {
    const clean = String(b64 || "").replace(/[\r\n\s]/g, "");
    const lookup = new Int16Array(128).fill(-1);
    for (let i = 0; i < __b64Chars.length; i++) lookup[__b64Chars.charCodeAt(i)] = i;
    const pad = clean.endsWith("==") ? 2 : clean.endsWith("=") ? 1 : 0;
    const len = Math.max(0, (clean.length * 3) / 4 - pad);
    const out = new Uint8Array(len);
    let p = 0;
    for (let i = 0; i < clean.length; i += 4) {
      const n0 = lookup[clean.charCodeAt(i)] & 63;
      const n1 = lookup[clean.charCodeAt(i + 1)] & 63;
      const n2 = clean[i + 2] === "=" ? 0 : (lookup[clean.charCodeAt(i + 2)] & 63);
      const n3 = clean[i + 3] === "=" ? 0 : (lookup[clean.charCodeAt(i + 3)] & 63);
      const triple = (n0 << 18) | (n1 << 12) | (n2 << 6) | n3;
      if (p < len) out[p++] = (triple >> 16) & 255;
      if (p < len) out[p++] = (triple >> 8) & 255;
      if (p < len) out[p++] = triple & 255;
    }
    return out;
  }

  // ---------- TextEncoder / TextDecoder (Full UTF-8) ----------
  class TextEncoder {
    constructor() { this.encoding = "utf-8"; }
    encode(str = "") {
      const s = String(str);
      const out = [];
      for (let i = 0; i < s.length; i++) {
        let cp = s.charCodeAt(i);
        if (cp >= 0xD800 && cp <= 0xDBFF && i + 1 < s.length) {
          const lo = s.charCodeAt(i + 1);
          if (lo >= 0xDC00 && lo <= 0xDFFF) {
            cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
            i++;
          }
        }
        if (cp < 0x80) out.push(cp);
        else if (cp < 0x800) out.push(0xC0 | (cp >> 6), 0x80 | (cp & 0x3F));
        else if (cp < 0x10000) out.push(0xE0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3F), 0x80 | (cp & 0x3F));
        else out.push(0xF0 | (cp >> 18), 0x80 | ((cp >> 12) & 0x3F), 0x80 | ((cp >> 6) & 0x3F), 0x80 | (cp & 0x3F));
      }
      return new Uint8Array(out);
    }
    encodeInto(src, dest) {
      const enc = this.encode(src);
      const n = Math.min(enc.length, dest.length);
      dest.set(enc.subarray(0, n));
      return { read: src.length, written: n };
    }
  }

  class TextDecoder {
    constructor(label = "utf-8") { this.encoding = String(label).toLowerCase(); }
    decode(input) {
      if (!input) return "";
      const bytes = input instanceof Uint8Array ? input : new Uint8Array(input.buffer || input);
      let out = "";
      let i = 0;
      while (i < bytes.length) {
        const b0 = bytes[i++];
        if (b0 < 0x80) out += String.fromCharCode(b0);
        else if ((b0 & 0xE0) === 0xC0 && i < bytes.length) {
          out += String.fromCharCode(((b0 & 0x1F) << 6) | (bytes[i++] & 0x3F));
        } else if ((b0 & 0xF0) === 0xE0 && i + 1 < bytes.length) {
          out += String.fromCharCode(((b0 & 0x0F) << 12) | ((bytes[i++] & 0x3F) << 6) | (bytes[i++] & 0x3F));
        } else if ((b0 & 0xF8) === 0xF0 && i + 2 < bytes.length) {
          let cp = ((b0 & 0x07) << 18) | ((bytes[i++] & 0x3F) << 12) | ((bytes[i++] & 0x3F) << 6) | (bytes[i++] & 0x3F);
          cp -= 0x10000;
          out += String.fromCharCode(0xD800 + (cp >> 10), 0xDC00 + (cp & 0x3FF));
        } else {
          out += "\uFFFD";
        }
      }
      return out;
    }
  }

  const __utf8Enc = new TextEncoder();
  const __utf8Dec = new TextDecoder();

  // ---------- Event & CustomEvent ----------
  class Event {
    constructor(type, init = {}) {
      this.type = String(type);
      this.bubbles = !!init.bubbles;
      this.cancelable = !!init.cancelable;
      this.composed = !!init.composed;
      this.defaultPrevented = false;
      this.target = null;
      this.currentTarget = null;
      this.timeStamp = __call("perfNow");
      this._stopped = false;
      this._immediateStopped = false;
    }
    preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
    stopPropagation() { this._stopped = true; }
    stopImmediatePropagation() { this._stopped = true; this._immediateStopped = true; }
  }

  class CustomEvent extends Event {
    constructor(type, init = {}) {
      super(type, init);
      this.detail = init.detail !== undefined ? init.detail : null;
    }
  }

  // ---------- URL & URLSearchParams ----------
  class URLSearchParams {
    constructor(init) {
      this._pairs = [];
      if (!init) return;
      if (init instanceof URLSearchParams) {
        this._pairs = init._pairs.map(([k, v]) => [k, v]);
      } else if (Array.isArray(init)) {
        for (const p of init) {
          if (Array.isArray(p) && p.length >= 2) this._pairs.push([String(p[0]), String(p[1])]);
        }
      } else if (typeof init === "object") {
        for (const [k, v] of Object.entries(init)) this._pairs.push([String(k), String(v)]);
      } else {
        const s = String(init).replace(/^\?/, "");
        if (s) {
          for (const part of s.split("&")) {
            if (!part) continue;
            const eq = part.indexOf("=");
            if (eq === -1) this._pairs.push([decodeURIComponent(part.replace(/\+/g, " ")), ""]);
            else {
              this._pairs.push([
                decodeURIComponent(part.slice(0, eq).replace(/\+/g, " ")),
                decodeURIComponent(part.slice(eq + 1).replace(/\+/g, " ")),
              ]);
            }
          }
        }
      }
    }
    _sync() { if (this._onChange) this._onChange(); }
    get(k) { const hit = this._pairs.find(([pk]) => pk === String(k)); return hit ? hit[1] : null; }
    getAll(k) { return this._pairs.filter(([pk]) => pk === String(k)).map(([, v]) => v); }
    has(k) { return this._pairs.some(([pk]) => pk === String(k)); }
    append(k, v) { this._pairs.push([String(k), String(v)]); this._sync(); }
    set(k, v) {
      const ks = String(k), vs = String(v);
      let done = false;
      this._pairs = this._pairs.filter(([pk]) => {
        if (pk !== ks) return true;
        if (!done) { done = true; return true; }
        return false;
      }).map(([pk, pv]) => (pk === ks ? [pk, vs] : [pk, pv]));
      if (!done) this._pairs.push([ks, vs]);
      this._sync();
    }
    delete(k) { const ks = String(k); this._pairs = this._pairs.filter(([pk]) => pk !== ks); this._sync(); }
    sort() { this._pairs.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)); this._sync(); }
    keys() { return this._pairs.map(([k]) => k); }
    values() { return this._pairs.map(([, v]) => v); }
    entries() { return this._pairs.map(([k, v]) => [k, v]); }
    forEach(cb, thisArg) { for (const [k, v] of this._pairs.slice()) cb.call(thisArg, v, k, this); }
    [Symbol.iterator]() { return this._pairs[Symbol.iterator](); }
    toString() {
      return this._pairs
        .map(([k, v]) => `${encodeURIComponent(k).replace(/%20/g, "+")}=${encodeURIComponent(v).replace(/%20/g, "+")}`)
        .join("&");
    }
  }

  class URL {
    constructor(input, base) {
      const res = __call("parseUrl", { url: String(input), base: base !== undefined ? String(base) : "" });
      if (!res || !res.ok) throw new TypeError(`Invalid URL: ${input}`);
      this.protocol = res.protocol;
      this.hostname = res.hostname;
      this.host = res.host;
      this.port = res.port;
      this.pathname = res.pathname;
      this.search = res.search;
      this.hash = res.hash;
      this.origin = res.origin;
      this.searchParams = new URLSearchParams(res.params);
      this.searchParams._onChange = () => {
        const qs = this.searchParams.toString();
        this.search = qs ? `?${qs}` : "";
      };
    }
    get href() {
      return `${this.protocol}//${this.host}${this.pathname}${this.search}${this.hash}`;
    }
    set href(v) {
      const u = new URL(v);
      this.protocol = u.protocol; this.hostname = u.hostname; this.host = u.host;
      this.port = u.port; this.pathname = u.pathname; this.search = u.search;
      this.hash = u.hash; this.origin = u.origin;
      this.searchParams._pairs = u.searchParams._pairs;
    }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }

  // ---------- Headers / Blob / FormData / AbortController / Request / Response ----------
  class Headers {
    constructor(init) {
      this._map = new Map();
      if (!init) return;
      if (init instanceof Headers) {
        init._map.forEach((v, k) => this._map.set(k, v));
      } else if (Array.isArray(init)) {
        for (const [k, v] of init) this.append(k, v);
      } else if (typeof init === "object") {
        for (const [k, v] of Object.entries(init)) this.set(k, v);
      }
    }
    get(k) { const v = this._map.get(String(k).toLowerCase()); return v === undefined ? null : v; }
    has(k) { return this._map.has(String(k).toLowerCase()); }
    set(k, v) { this._map.set(String(k).toLowerCase(), String(v)); }
    append(k, v) {
      const key = String(k).toLowerCase();
      const prev = this._map.get(key);
      this._map.set(key, prev ? `${prev}, ${v}` : String(v));
    }
    delete(k) { this._map.delete(String(k).toLowerCase()); }
    entries() { return Array.from(this._map.entries()); }
    keys() { return Array.from(this._map.keys()); }
    values() { return Array.from(this._map.values()); }
    forEach(cb, thisArg) { this._map.forEach((v, k) => cb.call(thisArg, v, k, this)); }
    [Symbol.iterator]() { return this._map.entries(); }
    toPlainObject() { const o = {}; this._map.forEach((v, k) => { o[k] = v; }); return o; }
  }

  class Blob {
    constructor(parts = [], opts = {}) {
      this.type = opts.type ? String(opts.type).toLowerCase() : "";
      const chunks = [];
      let total = 0;
      for (const p of parts) {
        const u = p instanceof Blob ? p._bytes : p instanceof Uint8Array ? p : __utf8Enc.encode(String(p));
        chunks.push(u);
        total += u.length;
      }
      this._bytes = new Uint8Array(total);
      let off = 0;
      for (const c of chunks) { this._bytes.set(c, off); off += c.length; }
      this.size = total;
    }
    async text() { return __utf8Dec.decode(this._bytes); }
    async arrayBuffer() { return this._bytes.slice().buffer; }
    async bytes() { return this._bytes.slice(); }
    slice(start = 0, end = this.size, contentType = "") {
      return new Blob([this._bytes.slice(start, end)], { type: contentType });
    }
  }

  class FormData {
    constructor(form) {
      this._entries = [];
      if (form && form.__domNodeId !== undefined && typeof form.querySelectorAll === "function") {
        for (const el of form.querySelectorAll("input, select, textarea")) {
          const name = el.getAttribute("name");
          if (!name || el.disabled) continue;
          const ty = String(el.getAttribute("type") || "").toLowerCase();
          if ((ty === "checkbox" || ty === "radio") && !el.checked) continue;
          if (ty === "submit" || ty === "button" || ty === "reset" || ty === "file") continue;
          const val = (ty === "checkbox" || ty === "radio") ? (el.value || "on") : (el.value ?? "");
          this._entries.push([name, val]);
        }
      }
    }
    append(k, v) { this._entries.push([String(k), v]); }
    set(k, v) {
      const ks = String(k);
      this._entries = this._entries.filter(([ek]) => ek !== ks);
      this._entries.push([ks, v]);
    }
    get(k) { const h = this._entries.find(([ek]) => ek === String(k)); return h ? h[1] : null; }
    getAll(k) { return this._entries.filter(([ek]) => ek === String(k)).map(([, v]) => v); }
    has(k) { return this._entries.some(([ek]) => ek === String(k)); }
    delete(k) { this._entries = this._entries.filter(([ek]) => ek !== String(k)); }
    entries() { return this._entries.slice(); }
    forEach(cb) { for (const [k, v] of this._entries) cb(v, k, this); }
    [Symbol.iterator]() { return this._entries[Symbol.iterator](); }
  }

  class AbortSignal {
    constructor() { this.aborted = false; this.reason = undefined; this._fns = []; }
    addEventListener(type, fn) { if (type === "abort") this._fns.push(fn); }
    removeEventListener(type, fn) { if (type === "abort") this._fns = this._fns.filter(f => f !== fn); }
    throwIfAborted() { if (this.aborted) throw this.reason || new Error("AbortError"); }
    static abort(reason) { const s = new AbortSignal(); s.aborted = true; s.reason = reason; return s; }
  }

  class AbortController {
    constructor() { this.signal = new AbortSignal(); }
    abort(reason) {
      if (this.signal.aborted) return;
      this.signal.aborted = true;
      this.signal.reason = reason || new Error("AbortError");
      const ev = new Event("abort");
      for (const fn of this.signal._fns) { try { fn(ev); } catch {} }
    }
  }

  class Request {
    constructor(input, init = {}) {
      if (input instanceof Request) {
        this.url = input.url;
        this.method = (init.method || input.method || "GET").toUpperCase();
        this.headers = new Headers(init.headers || input.headers);
        this.body = init.body !== undefined ? init.body : input.body;
        this.signal = init.signal || input.signal || null;
      } else {
        this.url = String(input);
        this.method = (init.method || "GET").toUpperCase();
        this.headers = new Headers(init.headers);
        this.body = init.body !== undefined ? init.body : null;
        this.signal = init.signal || null;
      }
    }
    clone() { return new Request(this); }
  }

  class Response {
    constructor(bodyBytes, init = {}) {
      this._bytes = bodyBytes instanceof Uint8Array ? bodyBytes : __utf8Enc.encode(String(bodyBytes ?? ""));
      this.status = init.status !== undefined ? init.status : 200;
      this.statusText = init.statusText || "";
      this.ok = this.status >= 200 && this.status < 300;
      this.url = init.url || "";
      this.headers = new Headers(init.headers);
      this.bodyUsed = false;
      this.type = "basic";
      this.redirected = false;
    }
    async text() { this.bodyUsed = true; return __utf8Dec.decode(this._bytes); }
    async json() { this.bodyUsed = true; return JSON.parse(__utf8Dec.decode(this._bytes)); }
    async arrayBuffer() { this.bodyUsed = true; return this._bytes.slice().buffer; }
    async bytes() { this.bodyUsed = true; return this._bytes.slice(); }
    async blob() { this.bodyUsed = true; return new Blob([this._bytes], { type: this.headers.get("content-type") || "" }); }
    clone() {
      return new Response(this._bytes.slice(), {
        status: this.status,
        statusText: this.statusText,
        url: this.url,
        headers: this.headers,
      });
    }
    static json(data, init = {}) {
      const h = new Headers(init.headers);
      if (!h.has("content-type")) h.set("content-type", "application/json");
      return new Response(JSON.stringify(data), { ...init, headers: h });
    }
  }

  function __encodeBody(body, headers) {
    if (body === null || body === undefined) return undefined;
    if (typeof body === "string") return __bytesToBase64(__utf8Enc.encode(body));
    if (body instanceof Uint8Array) return __bytesToBase64(body);
    if (body instanceof ArrayBuffer) return __bytesToBase64(new Uint8Array(body));
    if (body instanceof Blob) {
      if (body.type && !headers.has("content-type")) headers.set("content-type", body.type);
      return __bytesToBase64(body._bytes);
    }
    if (body instanceof URLSearchParams) {
      if (!headers.has("content-type")) headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
      return __bytesToBase64(__utf8Enc.encode(body.toString()));
    }
    if (body instanceof FormData) {
      const p = new URLSearchParams();
      for (const [k, v] of body.entries()) p.append(k, String(v));
      if (!headers.has("content-type")) headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
      return __bytesToBase64(__utf8Enc.encode(p.toString()));
    }
    return __bytesToBase64(__utf8Enc.encode(String(body)));
  }

  function __rawFetch(input, init = {}) {
    const req = input instanceof Request ? new Request(input, init) : new Request(input, init);
    if (req.signal && req.signal.aborted) {
      return Promise.reject(req.signal.reason || new Error("AbortError"));
    }
    const bodyB64 = __encodeBody(req.body, req.headers);
    return new Promise((resolve, reject) => {
      const res = __call("netFetch", {
        url: req.url,
        method: req.method,
        headers: req.headers.toPlainObject(),
        bodyB64,
        isXhr: false,
      });
      if (!res || !res.ok) {
        reject(new TypeError((res && res.error) || "Failed to fetch"));
        return;
      }
      resolve(new Response(__base64ToBytes(res.bodyB64), {
        status: res.status,
        statusText: res.statusText,
        url: res.url,
        headers: res.headers,
      }));
    });
  }

  let __swActive = null; // { scriptURL, scope, self, registration }
  class ExtendableEvent extends Event {
    constructor(type, init = {}) { super(type, init); this._promises = []; }
    waitUntil(p) { if (p && typeof p.then === "function") this._promises.push(p); }
  }
  class FetchEvent extends ExtendableEvent {
    constructor(type, init = {}) { super(type, init); this.request = init.request; this._responded = false; this._responsePromise = null; }
    respondWith(p) { this._responded = true; this._responsePromise = Promise.resolve(p); }
  }
  function fetch(input, init = {}) {
    const req = input instanceof Request ? new Request(input, init) : new Request(input, init);
    if (__swActive) {
      let absUrl = req.url;
      try { absUrl = new URL(req.url, __call("env").url).href; } catch {}
      if (absUrl.startsWith(__swActive.scope)) {
        const absReq = absUrl === req.url ? req : new Request(absUrl, { method: req.method, headers: req.headers, body: req.body, signal: req.signal });
        const ev = new FetchEvent("fetch", { request: absReq });
        __swActive.self._dispatch(ev);
        if (ev._responded && ev._responsePromise) return ev._responsePromise;
      }
    }
    return __rawFetch(req);
  }

  class XMLHttpRequest {
    constructor() {
      this.readyState = 0;
      this.status = 0;
      this.statusText = "";
      this.responseText = "";
      this.response = "";
      this.responseType = "";
      this.responseURL = "";
      this._method = "GET";
      this._url = "";
      this._headers = new Headers();
      this._respHeaders = new Headers();
      this._listeners = new Map();
      this.onreadystatechange = null;
      this.onload = null;
      this.onerror = null;
      this.onloadend = null;
    }
    addEventListener(type, fn) {
      const arr = this._listeners.get(type) || [];
      arr.push(fn);
      this._listeners.set(type, arr);
    }
    removeEventListener(type, fn) {
      const arr = this._listeners.get(type) || [];
      this._listeners.set(type, arr.filter(f => f !== fn));
    }
    _emit(type) {
      const ev = new Event(type);
      ev.target = this;
      const h = this["on" + type];
      if (typeof h === "function") h.call(this, ev);
      for (const fn of (this._listeners.get(type) || [])) fn.call(this, ev);
    }
    open(method, url) {
      this._method = String(method).toUpperCase();
      this._url = String(url);
      this.readyState = 1;
      this._emit("readystatechange");
    }
    setRequestHeader(k, v) { this._headers.set(k, v); }
    getResponseHeader(k) { return this._respHeaders.get(k); }
    getAllResponseHeaders() {
      return this._respHeaders.entries().map(([k, v]) => `${k}: ${v}`).join("\r\n");
    }
    abort() { this.readyState = 0; }
    send(body) {
      const bodyB64 = __encodeBody(body, this._headers);
      const res = __call("netFetch", {
        url: this._url,
        method: this._method,
        headers: this._headers.toPlainObject(),
        bodyB64,
        isXhr: true,
      });
      if (!res || !res.ok) {
        this.readyState = 4;
        this.status = 0;
        this._emit("readystatechange");
        this._emit("error");
        this._emit("loadend");
        return;
      }
      const bytes = __base64ToBytes(res.bodyB64);
      this.status = res.status;
      this.statusText = res.statusText || "";
      this.responseURL = res.url;
      this._respHeaders = new Headers(res.headers);
      this.responseText = __utf8Dec.decode(bytes);
      if (this.responseType === "json") {
        try { this.response = JSON.parse(this.responseText); } catch { this.response = null; }
      } else if (this.responseType === "arraybuffer") {
        this.response = bytes.buffer;
      } else {
        this.response = this.responseText;
      }
      this.readyState = 4;
      this._emit("readystatechange");
      this._emit("load");
      this._emit("loadend");
    }
  }

  // ---------- DOM Helpers ----------
  function __toCamel(s) { return s.replace(/-([a-z])/g, (_, c) => c.toUpperCase()); }
  function __toKebab(s) { return s.replace(/[A-Z]/g, c => "-" + c.toLowerCase()); }

  function __wrapNode(id) {
    if (id === null || id === undefined) return null;
    if (__nodeCache.has(id)) return __nodeCache.get(id);
    const el = new Element(id);
    __nodeCache.set(id, el);
    return el;
  }

  function __parseStyleString(raw) {
    const map = {};
    const s = String(raw || "");
    let start = 0, quote = null, pdepth = 0;
    for (let i = 0; i <= s.length; i++) {
      const ch = s[i];
      if (i < s.length) {
        if (quote) { if (ch === quote) quote = null; continue; }
        if (ch === '"' || ch === "'") { quote = ch; continue; }
        if (ch === "(") { pdepth++; continue; }
        if (ch === ")") { pdepth = Math.max(0, pdepth - 1); continue; }
        if (ch !== ";" || pdepth > 0) continue;
      }
      const part = s.slice(start, i);
      start = i + 1;
      const idx = part.indexOf(":");
      if (idx === -1) continue;
      const rawK = part.slice(0, idx).trim();
      const k = rawK.startsWith("--") ? rawK : rawK.toLowerCase();
      const v = part.slice(idx + 1).trim();
      if (k) map[k] = v;
    }
    return map;
  }

  function __serializeStyleMap(map) {
    return Object.entries(map).filter(([, v]) => v !== "" && v !== undefined).map(([k, v]) => `${k}: ${v}`).join("; ");
  }

  class DocumentFragment {
    constructor() { this.nodeType = 11; this.nodeName = "#document-fragment"; this._children = []; }
    appendChild(child) { this._children.push(child); return child; }
    append(...nodes) { for (const n of nodes) this._children.push(typeof n === "string" ? document.createTextNode(n) : n); }
    prepend(...nodes) { this._children.unshift(...nodes.map(n => (typeof n === "string" ? document.createTextNode(n) : n))); }
    get childNodes() { return this._children.slice(); }
    get children() { return this._children.filter(c => c instanceof Element && c.nodeType === 1); }
  }

  class Element {
    constructor(nodeId) {
      this.__domNodeId = nodeId;
      Object.defineProperty(this, "_infoCache", { value: null, writable: true, enumerable: false });
    }
    _info() { return __call("nodeInfo", { id: this.__domNodeId }) || {}; }
    get nodeType() { return this._info().nodeType || 1; }
    get tagName() { return this._info().tagName || ""; }
    get nodeName() { return this._info().tagName || ""; }
    get localName() { return this._info().localName || ""; }
    get nodeValue() { return this._info().nodeValue || null; }
    get id() { return this.getAttribute("id") || ""; }
    set id(v) { this.setAttribute("id", String(v)); }
    get className() { return this.getAttribute("class") || ""; }
    set className(v) { this.setAttribute("class", String(v)); }
    get href() { return this.getAttribute("href") || ""; }
    set href(v) { this.setAttribute("href", String(v)); }
    get src() { return this.getAttribute("src") || ""; }
    set src(v) { this.setAttribute("src", String(v)); }
    get currentSrc() { return this.getAttribute("src") || ""; }
    get alt() { return this.getAttribute("alt") || ""; }
    set alt(v) { this.setAttribute("alt", String(v)); }
    get name() { return this.getAttribute("name") || ""; }
    set name(v) { this.setAttribute("name", String(v)); }
    get type() { return this.getAttribute("type") || ""; }
    set type(v) { this.setAttribute("type", String(v)); }
    get placeholder() { return this.getAttribute("placeholder") || ""; }
    set placeholder(v) { this.setAttribute("placeholder", String(v)); }
    get value() { return this._info().value || ""; }
    set value(v) { __call("setFormValue", { id: this.__domNodeId, value: String(v) }); }
    get checked() { return !!this._info().checked; }
    set checked(v) { __call("setChecked", { id: this.__domNodeId, value: !!v }); }
    get disabled() { return !!this._info().disabled; }
    set disabled(v) { if (v) this.setAttribute("disabled", ""); else this.removeAttribute("disabled"); }
    get textContent() { return this._info().textContent || ""; }
    set textContent(v) { __call("setText", { id: this.__domNodeId, value: String(v ?? "") }); }
    get innerText() { return this._info().innerText || ""; }
    set innerText(v) { __call("setText", { id: this.__domNodeId, value: String(v ?? "") }); }
    get innerHTML() { return this._info().innerHTML || ""; }
    set innerHTML(v) { __call("setInnerHTML", { id: this.__domNodeId, value: String(v ?? "") }); }
    get outerHTML() { return this._info().outerHTML || ""; }
    set outerHTML(v) { __call("setOuterHTML", { id: this.__domNodeId, value: String(v ?? "") }); }
    get parentNode() { const pid = this._info().parentId; return pid === null || pid === undefined ? null : __wrapNode(pid); }
    get parentElement() { const p = this.parentNode; return p && p.nodeType === 1 ? p : null; }
    get children() { return (this._info().children || []).map(__wrapNode); }
    get childNodes() { return (this._info().childNodes || []).map(__wrapNode); }
    get childElementCount() { return (this._info().children || []).length; }
    get firstChild() { const arr = this._info().childNodes || []; return arr.length ? __wrapNode(arr[0]) : null; }
    get lastChild() { const arr = this._info().childNodes || []; return arr.length ? __wrapNode(arr[arr.length - 1]) : null; }
    get firstElementChild() { const arr = this._info().children || []; return arr.length ? __wrapNode(arr[0]) : null; }
    get lastElementChild() { const arr = this._info().children || []; return arr.length ? __wrapNode(arr[arr.length - 1]) : null; }
    get nextSibling() { const x = this._info().nextSibling; return x == null ? null : __wrapNode(x); }
    get previousSibling() { const x = this._info().prevSibling; return x == null ? null : __wrapNode(x); }
    get nextElementSibling() { const x = this._info().nextElementSibling; return x == null ? null : __wrapNode(x); }
    get previousElementSibling() { const x = this._info().prevElementSibling; return x == null ? null : __wrapNode(x); }
    get attributes() {
      const a = this._info().attrs || {};
      return Object.entries(a).map(([name, value]) => ({ name, value }));
    }
    get classList() {
      const self = this;
      const read = () => (self.getAttribute("class") || "").split(/\s+/).filter(Boolean);
      const write = (arr) => self.setAttribute("class", arr.join(" "));
      return {
        contains: (c) => read().includes(String(c)),
        add: (...cs) => { const a = read(); for (const c of cs) if (c && !a.includes(c)) a.push(c); write(a); },
        remove: (...cs) => write(read().filter(x => !cs.includes(x))),
        toggle: (c, force) => {
          const a = read(); const i = a.indexOf(c);
          const add = force !== undefined ? !!force : i === -1;
          if (add && i === -1) a.push(c);
          else if (!add && i !== -1) a.splice(i, 1);
          write(a); return add;
        },
        replace: (oldC, newC) => {
          const a = read(); const i = a.indexOf(oldC);
          if (i === -1) return false;
          a[i] = newC; write(a); return true;
        },
        get length() { return read().length; },
        toString: () => self.getAttribute("class") || "",
      };
    }
    get dataset() {
      const self = this;
      return new Proxy({}, {
        get(_, prop) {
          if (typeof prop !== "string") return undefined;
          const v = self.getAttribute("data-" + __toKebab(prop));
          return v === null ? undefined : v;
        },
        set(_, prop, val) {
          if (typeof prop === "string") self.setAttribute("data-" + __toKebab(prop), String(val));
          return true;
        },
        deleteProperty(_, prop) {
          if (typeof prop === "string") self.removeAttribute("data-" + __toKebab(prop));
          return true;
        },
        ownKeys() {
          const attrs = self._info().attrs || {};
          return Object.keys(attrs).filter(k => k.startsWith("data-")).map(k => __toCamel(k.slice(5)));
        },
        getOwnPropertyDescriptor(_, prop) {
          const v = self.getAttribute("data-" + __toKebab(prop));
          if (v === null) return undefined;
          return { value: v, writable: true, enumerable: true, configurable: true };
        },
      });
    }
    get style() {
      const self = this;
      return new Proxy({}, {
        get(_, prop) {
          if (prop === "cssText") return self.getAttribute("style") || "";
          if (prop === "getPropertyValue") return (k) => __parseStyleString(self.getAttribute("style"))[String(k).toLowerCase()] || "";
          if (prop === "setProperty") return (k, v) => {
            const m = __parseStyleString(self.getAttribute("style"));
            if (v === "" || v === null || v === undefined) delete m[String(k).toLowerCase()];
            else m[String(k).toLowerCase()] = String(v);
            self.setAttribute("style", __serializeStyleMap(m));
          };
          if (prop === "removeProperty") return (k) => {
            const m = __parseStyleString(self.getAttribute("style"));
            const prev = m[String(k).toLowerCase()] || "";
            delete m[String(k).toLowerCase()];
            self.setAttribute("style", __serializeStyleMap(m));
            return prev;
          };
          if (typeof prop !== "string") return undefined;
          return __parseStyleString(self.getAttribute("style"))[__toKebab(prop)] || "";
        },
        set(_, prop, val) {
          if (prop === "cssText") { self.setAttribute("style", String(val || "")); return true; }
          if (typeof prop === "string") {
            const m = __parseStyleString(self.getAttribute("style"));
            const key = __toKebab(prop);
            if (val === "" || val === null || val === undefined) delete m[key];
            else m[key] = String(val);
            self.setAttribute("style", __serializeStyleMap(m));
          }
          return true;
        },
      });
    }
    getAttribute(name) { return __call("getAttr", { id: this.__domNodeId, name: String(name) }); }
    setAttribute(name, val) { __call("setAttr", { id: this.__domNodeId, name: String(name), value: String(val) }); }
    removeAttribute(name) { __call("removeAttr", { id: this.__domNodeId, name: String(name) }); }
    hasAttribute(name) { return !!__call("hasAttr", { id: this.__domNodeId, name: String(name) }); }
    toggleAttribute(name, force) {
      const has = this.hasAttribute(name);
      const next = force !== undefined ? !!force : !has;
      if (next) this.setAttribute(name, ""); else this.removeAttribute(name);
      return next;
    }
    appendChild(child) {
      if (child instanceof DocumentFragment) {
        for (const c of child._children) this.appendChild(c);
        child._children = [];
        return child;
      }
      __call("appendChild", { parent: this.__domNodeId, child: child.__domNodeId });
      return child;
    }
    removeChild(child) {
      __call("removeChild", { parent: this.__domNodeId, child: child.__domNodeId });
      return child;
    }
    append(...nodes) {
      for (const n of nodes) {
        this.appendChild(typeof n === "string" ? document.createTextNode(n) : n);
      }
    }
    prepend(...nodes) {
      const html = nodes.map(n => (typeof n === "string" ? n : n.outerHTML)).join("");
      this.insertAdjacentHTML("afterbegin", html);
    }
    before(...nodes) {
      const html = nodes.map(n => (typeof n === "string" ? n : n.outerHTML)).join("");
      this.insertAdjacentHTML("beforebegin", html);
    }
    after(...nodes) {
      const html = nodes.map(n => (typeof n === "string" ? n : n.outerHTML)).join("");
      this.insertAdjacentHTML("afterend", html);
    }
    replaceWith(...nodes) {
      this.outerHTML = nodes.map(n => (typeof n === "string" ? n : n.outerHTML)).join("");
    }
    remove() { __call("detach", { id: this.__domNodeId }); }
    cloneNode(deep = false) { return __wrapNode(__call("cloneNode", { id: this.__domNodeId, deep: !!deep })); }
    insertAdjacentHTML(pos, html) { __call("insertAdjacentHTML", { id: this.__domNodeId, position: String(pos), html: String(html) }); }
    insertAdjacentText(pos, txt) {
      const esc = String(txt).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
      this.insertAdjacentHTML(pos, esc);
    }
    querySelector(sel) { return __wrapNode(__call("querySelector", { root: this.__domNodeId, selector: String(sel) })); }
    querySelectorAll(sel) { return (__call("querySelectorAll", { root: this.__domNodeId, selector: String(sel) }) || []).map(__wrapNode); }
    getElementsByTagName(tag) { return (__call("getElementsByTagName", { root: this.__domNodeId, tag: String(tag) }) || []).map(__wrapNode); }
    getElementsByClassName(cls) { return (__call("getElementsByClassName", { root: this.__domNodeId, className: String(cls) }) || []).map(__wrapNode); }
    matches(sel) { return !!__call("matches", { id: this.__domNodeId, selector: String(sel) }); }
    closest(sel) { return __wrapNode(__call("closest", { id: this.__domNodeId, selector: String(sel) })); }
    contains(other) { return !!(other && other.__domNodeId !== undefined && __call("contains", { id: this.__domNodeId, other: other.__domNodeId })); }
    focus() { __call("focus", { id: this.__domNodeId }); }
    blur() {}
    scrollIntoView() {}
    getBoundingClientRect() { return __call("rect", { id: this.__domNodeId }); }
    getClientRects() { return [this.getBoundingClientRect()]; }
    get offsetWidth() { return Math.round(this.getBoundingClientRect().width); }
    get offsetHeight() { return Math.round(this.getBoundingClientRect().height); }
    get offsetLeft() { return Math.round(this.getBoundingClientRect().left); }
    get offsetTop() { return Math.round(this.getBoundingClientRect().top); }
    get clientWidth() { return this.offsetWidth; }
    get clientHeight() { return this.offsetHeight; }
    get scrollWidth() { return Math.round(this.getBoundingClientRect().scrollWidth || this.offsetWidth); }
    get scrollHeight() { return Math.round(this.getBoundingClientRect().scrollHeight || this.offsetHeight); }
    attachShadow(init = {}) {
      const mode = init && init.mode === "closed" ? "closed" : "open";
      const root = new DocumentFragment();
      root.mode = mode;
      root.host = this;
      root.querySelector = (s) => this.querySelector(s);
      root.querySelectorAll = (s) => this.querySelectorAll(s);
      Object.defineProperty(this, "_shadowRoot", { value: root, configurable: true, enumerable: false });
      return root;
    }
    get shadowRoot() { return this._shadowRoot && this._shadowRoot.mode === "open" ? this._shadowRoot : null; }
    get open() { return this.hasAttribute("open"); }
    set open(v) { if (v) this.setAttribute("open", ""); else this.removeAttribute("open"); }
    show() { this.setAttribute("open", ""); }
    showModal() { this.setAttribute("open", ""); this.setAttribute("aria-modal", "true"); }
    close(ret) {
      if (ret !== undefined) this.returnValue = String(ret);
      this.removeAttribute("open");
      this.removeAttribute("aria-modal");
      this.dispatchEvent(new Event("close"));
    }
    get content() {
      if (!this._tplContent) {
        const frag = new DocumentFragment();
        const raw = this.innerHTML;
        frag.innerHTML = raw;
        frag.cloneNode = () => {
          const d = document.createElement("div");
          d.innerHTML = raw;
          const out = new DocumentFragment();
          out.innerHTML = raw;
          out.textContent = d.textContent;
          return out;
        };
        Object.defineProperty(this, "_tplContent", { value: frag, configurable: true, enumerable: false });
      }
      return this._tplContent;
    }
    _resolveFrameInfo() {
      const rawSrc = this.getAttribute("src") || "";
      let abs = rawSrc;
      try { if (rawSrc) abs = new URL(rawSrc, __call("env").url).href; } catch {}
      const info = __call("frameInfo", { url: abs });
      if (info) return info;
      const sd = this.getAttribute("srcdoc");
      if (sd !== null && sd !== undefined) {
        return { url: "about:srcdoc", origin: __call("env").origin, title: "", html: sd };
      }
      return { url: abs || "about:blank", origin: "", title: "", html: "" };
    }
    get contentDocument() {
      if (this.tagName !== "IFRAME") return null;
      const info = this._resolveFrameInfo();
      return new DOMParser().parseFromString(info.html || "", "text/html");
    }
    get contentWindow() {
      if (this.tagName !== "IFRAME") return null;
      const selfEl = this;
      const info = this._resolveFrameInfo();
      return {
        location: { href: info.url, origin: info.origin },
        get document() { return selfEl.contentDocument; },
        postMessage(data, targetOrigin = "*") {
          if (targetOrigin !== "*" && info.origin && targetOrigin !== info.origin) return;
          Promise.resolve().then(() => {
            window.dispatchEvent(new MessageEvent("message", { data: structuredClone(data), origin: info.origin || __call("env").origin, source: selfEl }));
          });
        },
      };
    }
    checkValidity() {
      if (this.hasAttribute("required") && !String(this.value || "").trim()) return false;
      return true;
    }
    addEventListener(type, fn, opts) { __addListener(this.__domNodeId, String(type), fn, opts); }
    removeEventListener(type, fn) { __removeListener(this.__domNodeId, String(type), fn); }
    dispatchEvent(ev) {
      ev.target = this;
      const chain = __call("ancestorChain", { id: this.__domNodeId }) || [this.__domNodeId];
      for (let i = 0; i < chain.length; i++) {
        const nid = chain[i];
        __fireSingle(nid, __wrapNode(nid), ev);
        if (!ev.bubbles || ev._stopped) break;
      }
      if (ev.bubbles && !ev._stopped) {
        __fireSingle(-2, document, ev);
        if (!ev._stopped) __fireSingle(-1, window, ev);
      }
      return !ev.defaultPrevented;
    }
    click() {
      const prep = __call("clickPrep", { id: this.__domNodeId });
      if (prep && prep.onclick) {
        try { (0, eval)(prep.onclick); } catch (e) { __call("console", { level: "error", text: String(e) }); }
      }
      if (this.tagName === "SUMMARY" && this.parentElement && this.parentElement.tagName === "DETAILS") {
        this.parentElement.open = !this.parentElement.open;
        this.parentElement.dispatchEvent(new Event("toggle"));
      }
      this.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
    }
    // HTMLMediaElement surface (<video>/<audio>)
    canPlayType(mime) {
      const m = String(mime || "").toLowerCase();
      if (m.includes("mp4") || m.includes("webm") || m.includes("mpegurl") || m.includes("ogg")) return "probably";
      return "";
    }
    play() { this._paused = false; return Promise.resolve(); }
    pause() { this._paused = true; }
    load() {}
    get paused() { return this._paused !== false; }
    get readyState() { return this.src ? 4 : 0; }
    // Canvas2D surface stub
    getContext(kind) {
      if (kind !== "2d") return null;
      return {
        fillStyle: "#000", strokeStyle: "#000", font: "14px sans-serif",
        fillRect() {}, strokeRect() {}, clearRect() {}, beginPath() {}, closePath() {},
        moveTo() {}, lineTo() {}, arc() {}, fill() {}, stroke() {}, save() {}, restore() {},
        translate() {}, scale() {}, rotate() {}, drawImage() {}, fillText() {}, strokeText() {},
        measureText: (t) => ({ width: String(t || "").length * 7 }),
      };
    }
    toDataURL() { return "data:image/png;base64,"; }
    toJSON() { return { __domNodeId: this.__domNodeId }; }
  }

  // ---------- MutationObserver / ResizeObserver / IntersectionObserver ----------
  class MutationObserver {
    constructor(cb) { this._cb = cb; this._targets = []; }
    observe(target, opts = {}) {
      if (target && target.__domNodeId !== undefined) {
        this._targets.push({ id: target.__domNodeId, opts });
        __observers.add(this);
      }
    }
    disconnect() { this._targets = []; __observers.delete(this); }
    takeRecords() { return []; }
    _deliver(records) {
      const matched = [];
      for (const r of records) {
        const hit = this._targets.some(t => {
          if (t.id === r.targetId) return true;
          if (t.opts.subtree) return !!__call("contains", { id: t.id, other: r.targetId });
          return false;
        });
        if (hit) {
          matched.push({
            type: r.type,
            target: __wrapNode(r.targetId),
            attributeName: r.attributeName || null,
            addedNodes: (r.addedIds || []).map(__wrapNode),
            removedNodes: (r.removedIds || []).map(__wrapNode),
          });
        }
      }
      if (matched.length > 0) {
        try { this._cb(matched, this); } catch (e) { __call("console", { level: "error", text: String(e) }); }
      }
    }
  }

  class ResizeObserver {
    constructor(cb) { this._cb = cb; this._targets = new Set(); }
    observe(target) {
      if (!target || target.__domNodeId === undefined) return;
      this._targets.add(target);
      Promise.resolve().then(() => {
        if (!this._targets.has(target)) return;
        const r = target.getBoundingClientRect();
        try {
          this._cb([{ target, contentRect: r, borderBoxSize: [{ inlineSize: r.width, blockSize: r.height }], contentBoxSize: [{ inlineSize: r.width, blockSize: r.height }] }], this);
        } catch (e) { __call("console", { level: "error", text: String(e) }); }
      });
    }
    unobserve(target) { this._targets.delete(target); }
    disconnect() { this._targets.clear(); }
  }

  class IntersectionObserver {
    constructor(cb) { this._cb = cb; this._targets = new Set(); }
    observe(target) {
      if (!target || target.__domNodeId === undefined) return;
      this._targets.add(target);
      Promise.resolve().then(() => {
        if (!this._targets.has(target)) return;
        const r = target.getBoundingClientRect();
        const env = __call("env");
        const isIntersecting = r.width > 0 && r.height > 0 && r.right > 0 && r.bottom > 0 && r.left < env.width && r.top < env.height;
        try {
          this._cb([{
            target,
            isIntersecting,
            intersectionRatio: isIntersecting ? 1 : 0,
            boundingClientRect: r,
            intersectionRect: isIntersecting ? r : { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 },
            rootBounds: { x: 0, y: 0, width: env.width, height: env.height, top: 0, left: 0, right: env.width, bottom: env.height },
            time: performance.now(),
          }], this);
        } catch (e) { __call("console", { level: "error", text: String(e) }); }
      });
    }
    unobserve(target) { this._targets.delete(target); }
    disconnect() { this._targets.clear(); }
    takeRecords() { return []; }
  }

  const __customEls = new Map();
  const __customWaiters = new Map();
  const customElements = {
    define(name, ctor) {
      const k = String(name).toLowerCase();
      __customEls.set(k, ctor);
      const waiters = __customWaiters.get(k);
      if (waiters) { for (const w of waiters) w(ctor); __customWaiters.delete(k); }
    },
    get(name) { return __customEls.get(String(name).toLowerCase()); },
    upgrade() {},
    whenDefined(name) {
      const k = String(name).toLowerCase();
      if (__customEls.has(k)) return Promise.resolve(__customEls.get(k));
      return new Promise((res) => {
        const arr = __customWaiters.get(k) || [];
        arr.push(res);
        __customWaiters.set(k, arr);
      });
    },
  };

  class MessageEvent extends Event {
    constructor(type, init = {}) {
      super(type, init);
      this.data = init.data;
      this.origin = init.origin || "";
      this.source = init.source || null;
    }
  }

  function postMessage(data, targetOrigin = "*") {
    const origin = __call("env").origin;
    Promise.resolve().then(() => {
      window.dispatchEvent(new MessageEvent("message", { data, origin, source: window }));
    });
  }

  // ---------- Storage Proxy ----------
  function __makeStorage(kind) {
    const api = {
      getItem: (k) => __call("storageGet", { kind, key: String(k) }),
      setItem: (k, v) => { __call("storageSet", { kind, key: String(k), value: String(v) }); },
      removeItem: (k) => { __call("storageRemove", { kind, key: String(k) }); },
      clear: () => { __call("storageClear", { kind }); },
      key: (i) => (__call("storageKeys", { kind }) || [])[i] ?? null,
    };
    return new Proxy(api, {
      get(t, prop) {
        if (prop === "length") return (__call("storageKeys", { kind }) || []).length;
        if (prop in t) return t[prop];
        if (typeof prop === "string") {
          const v = __call("storageGet", { kind, key: prop });
          return v === null ? undefined : v;
        }
        return undefined;
      },
      set(t, prop, val) {
        if (typeof prop === "string" && !(prop in t)) {
          __call("storageSet", { kind, key: prop, value: String(val) });
          return true;
        }
        return false;
      },
      deleteProperty(_, prop) {
        if (typeof prop === "string") __call("storageRemove", { kind, key: prop });
        return true;
      },
    });
  }

  const localStorage = __makeStorage("local");
  const sessionStorage = __makeStorage("session");

  // ---------- Location / History / Navigator / Screen / Document ----------
  const location = {
    get href() { return __call("env").url; },
    set href(v) { __call("navigate", { url: String(v) }); },
    get protocol() { return __call("env").protocol; },
    get hostname() { return __call("env").hostname; },
    get host() { return __call("env").host; },
    get port() { return __call("env").port; },
    get pathname() { return __call("env").pathname; },
    get search() { return __call("env").search; },
    get hash() { return __call("env").hash; },
    get origin() { return __call("env").origin; },
    assign: (u) => { __call("navigate", { url: String(u) }); },
    replace: (u) => { __call("navigate", { url: String(u) }); },
    reload: () => { __call("navigate", { url: __call("env").url }); },
    toString: () => __call("env").url,
  };

  let __historyState = null;
  let __histStack = [{ url: __call("env").url, state: null }];
  let __histIdx = 0;
  function __emitPopOrHash(prevUrl, nextUrl, state) {
    Promise.resolve().then(() => {
      window.dispatchEvent(Object.assign(new Event("popstate"), { state }));
      try {
        const ph = new URL(prevUrl).hash;
        const nh = new URL(nextUrl).hash;
        if (ph !== nh) {
          window.dispatchEvent(Object.assign(new Event("hashchange"), { oldURL: prevUrl, newURL: nextUrl }));
        }
      } catch {}
    });
  }
  const history = {
    get state() { return __historyState; },
    get length() { return Math.max(__histStack.length, __call("env").historyLen || 1); },
    pushState(state, _title, url) {
      __historyState = structuredClone(state);
      const prev = __call("env").url;
      if (url !== undefined && url !== null) __call("historyPush", { url: String(url) });
      const next = __call("env").url;
      __histStack = __histStack.slice(0, __histIdx + 1);
      __histStack.push({ url: next, state: __historyState });
      __histIdx = __histStack.length - 1;
      if (prev !== next) {
        try {
          if (new URL(prev).hash !== new URL(next).hash) {
            Promise.resolve().then(() => window.dispatchEvent(Object.assign(new Event("hashchange"), { oldURL: prev, newURL: next })));
          }
        } catch {}
      }
    },
    replaceState(state, _title, url) {
      __historyState = structuredClone(state);
      if (url !== undefined && url !== null) __call("historyReplace", { url: String(url) });
      __histStack[__histIdx] = { url: __call("env").url, state: __historyState };
    },
    go(delta = 0) {
      const target = __histIdx + (Number(delta) || 0);
      if (target < 0 || target >= __histStack.length || target === __histIdx) return;
      const prev = __call("env").url;
      __histIdx = target;
      const entry = __histStack[__histIdx];
      __historyState = entry.state;
      __call("historyReplace", { url: entry.url });
      __emitPopOrHash(prev, entry.url, entry.state);
    },
    back() { history.go(-1); },
    forward() { history.go(1); },
  };

  let __clipboardText = "";
  const navigator = {
    userAgent: __env.ua,
    platform: __env.platform,
    vendor: __env.vendor,
    language: __env.locale,
    languages: Object.freeze([__env.locale, "en"]),
    hardwareConcurrency: __env.hardwareConcurrency,
    deviceMemory: __env.deviceMemory,
    webdriver: false,
    cookieEnabled: true,
    onLine: true,
    maxTouchPoints: __env.hasTouch ? 5 : 0,
    plugins: [],
    mimeTypes: [],
    connection: { effectiveType: "4g", rtt: 50, downlink: 10, saveData: false, addEventListener() {}, removeEventListener() {} },
    userAgentData: {
      mobile: __env.isMobile,
      platform: __env.secChUaPlatform.replace(/"/g, ""),
      brands: [
        { brand: "Chromium", version: "134" },
        { brand: "Google Chrome", version: "134" },
      ],
    },
    permissions: { query: () => Promise.resolve({ state: "prompt", onchange: null, addEventListener() {} }) },
    clipboard: {
      writeText: (t) => { __clipboardText = String(t ?? ""); return Promise.resolve(); },
      readText: () => Promise.resolve(__clipboardText),
    },
    serviceWorker: {
      get controller() {
        if (!__swActive) return null;
        return {
          scriptURL: __swActive.scriptURL,
          state: "activated",
          postMessage(data) {
            Promise.resolve().then(() => {
              __swActive.self._dispatch(new MessageEvent("message", { data: structuredClone(data), origin: __call("env").origin }));
            });
          },
        };
      },
      get ready() {
        return __swActive ? Promise.resolve(__swActive.registration) : new Promise(() => {});
      },
      async register(scriptURL, opts = {}) {
        const baseUrl = __call("env").url;
        const absUrl = new URL(String(scriptURL), baseUrl).href;
        const scopeUrl = opts && opts.scope ? new URL(String(opts.scope), baseUrl).href : new URL("./", absUrl).href;
        const resp = await __rawFetch(absUrl);
        if (!resp.ok) throw new TypeError("ServiceWorker script fetch failed: " + resp.status);
        const code = await resp.text();
        const listeners = new Map();
        const swSelf = {
          location: { href: absUrl, origin: new URL(absUrl).origin },
          addEventListener(t, fn) { const a = listeners.get(t) || []; a.push(fn); listeners.set(t, a); },
          removeEventListener(t, fn) { listeners.set(t, (listeners.get(t) || []).filter(f => f !== fn)); },
          _dispatch(ev) { for (const fn of (listeners.get(ev.type) || [])) { try { fn.call(swSelf, ev); } catch (e) { __call("console", { level: "error", text: String(e) }); } } },
          skipWaiting: () => Promise.resolve(),
          clients: { claim: () => Promise.resolve(), matchAll: () => Promise.resolve([]) },
        };
        const registration = {
          scope: scopeUrl,
          active: { scriptURL: absUrl, state: "activated" },
          installing: null,
          waiting: null,
          update: () => Promise.resolve(),
          unregister: () => { if (__swActive && __swActive.scope === scopeUrl) __swActive = null; return Promise.resolve(true); },
          addEventListener() {},
        };
        swSelf.registration = registration;
        const runner = new Function("self", "caches", "fetch", "Response", "Request", "Headers", "URL", "console", "registration", "clients", "skipWaiting", "location", "ExtendableEvent", "FetchEvent", code);
        runner(swSelf, caches, __rawFetch, Response, Request, Headers, URL, console, registration, swSelf.clients, swSelf.skipWaiting, swSelf.location, ExtendableEvent, FetchEvent);
        const inst = new ExtendableEvent("install");
        swSelf._dispatch(inst);
        if (inst._promises.length) await Promise.all(inst._promises);
        const act = new ExtendableEvent("activate");
        swSelf._dispatch(act);
        if (act._promises.length) await Promise.all(act._promises);
        __swActive = { scriptURL: absUrl, scope: scopeUrl, self: swSelf, registration };
        return registration;
      },
      getRegistration: () => Promise.resolve(__swActive ? __swActive.registration : undefined),
      getRegistrations: () => Promise.resolve(__swActive ? [__swActive.registration] : []),
      addEventListener() {},
      removeEventListener() {},
    },
    sendBeacon: (url, data) => {
      try { __call("netFetch", { url: String(url), method: "POST", bodyB64: __encodeBody(data, new Headers()) }); return true; }
      catch { return false; }
    },
  };

  const screen = {
    width: __env.width,
    height: __env.height,
    availWidth: __env.width,
    availHeight: __env.height,
    colorDepth: 24,
    pixelDepth: 24,
  };

  const document = {
    nodeType: 9,
    nodeName: "#document",
    get title() { return __call("docProp", { prop: "title" }) || ""; },
    set title(v) { __call("setDocTitle", { value: String(v) }); },
    get URL() { return __call("env").url; },
    get documentURI() { return __call("env").url; },
    get domain() { return __call("env").hostname; },
    get location() { return location; },
    get cookie() { return __call("getCookie") || ""; },
    set cookie(v) { __call("setCookie", { value: String(v) }); },
    get readyState() { return __docReadyState; },
    get hidden() { return false; },
    get visibilityState() { return "visible"; },
    get characterSet() { return "UTF-8"; },
    get compatMode() { return "CSS1Compat"; },
    get referrer() { return ""; },
    get body() { return __wrapNode(__call("docProp", { prop: "body" })); },
    get head() { return __wrapNode(__call("docProp", { prop: "head" })); },
    get documentElement() { return __wrapNode(__call("docProp", { prop: "documentElement" })); },
    get activeElement() { return __wrapNode(__call("docProp", { prop: "activeElement" })); },
    get links() { return (__call("docProp", { prop: "links" }) || []).map(__wrapNode); },
    get images() { return (__call("docProp", { prop: "images" }) || []).map(__wrapNode); },
    get forms() { return (__call("docProp", { prop: "forms" }) || []).map(__wrapNode); },
    get scripts() { return (__call("docProp", { prop: "scripts" }) || []).map(__wrapNode); },
    getElementById: (id) => __wrapNode(__call("getElementById", { id: String(id) })),
    querySelector: (sel) => __wrapNode(__call("querySelector", { root: 0, selector: String(sel) })),
    querySelectorAll: (sel) => (__call("querySelectorAll", { root: 0, selector: String(sel) }) || []).map(__wrapNode),
    getElementsByTagName: (tag) => (__call("getElementsByTagName", { root: 0, tag: String(tag) }) || []).map(__wrapNode),
    getElementsByClassName: (cls) => (__call("getElementsByClassName", { root: 0, className: String(cls) }) || []).map(__wrapNode),
    getElementsByName: (name) => (__call("getElementsByName", { name: String(name) }) || []).map(__wrapNode),
    createElement: (tag) => __wrapNode(__call("createElement", { tag: String(tag) })),
    createElementNS: (_ns, tag) => __wrapNode(__call("createElement", { tag: String(tag) })),
    createTextNode: (txt) => __wrapNode(__call("createTextNode", { text: String(txt) })),
    createComment: (txt) => __wrapNode(__call("createComment", { text: String(txt) })),
    createDocumentFragment: () => new DocumentFragment(),
    createEvent: (t) => new Event(t),
    createTreeWalker: (root, whatToShow = 0xffffffff, filter = null) => {
      const list = [];
      const walk = (node) => {
        if (!node) return;
        const mask = node.nodeType === 1 ? 1 : node.nodeType === 3 ? 4 : node.nodeType === 8 ? 128 : 0;
        if (!mask || (whatToShow & mask)) {
          const acc = !filter ? 1 : (typeof filter === "function" ? filter(node) : (filter.acceptNode ? filter.acceptNode(node) : 1));
          if (acc === 1 && node !== root) list.push(node);
        }
        const ch = node.childNodes || [];
        for (let i = 0; i < ch.length; i++) walk(ch[i]);
      };
      walk(root);
      let idx = -1;
      const tw = {
        root, whatToShow, filter,
        get currentNode() { return idx >= 0 && idx < list.length ? list[idx] : root; },
        set currentNode(n) { const f = list.indexOf(n); idx = f; },
        nextNode() { if (idx + 1 < list.length) { idx++; return list[idx]; } return null; },
        previousNode() { if (idx > 0) { idx--; return list[idx]; } return null; },
        firstChild() { idx = list.length ? 0 : -1; return idx >= 0 ? list[0] : null; },
        lastChild() { idx = list.length ? list.length - 1 : -1; return idx >= 0 ? list[idx] : null; },
      };
      return tw;
    },
    createNodeIterator: (root, whatToShow, filter) => document.createTreeWalker(root, whatToShow, filter),
    createRange: () => {
      let _start = null, _end = null;
      return {
        get startContainer() { return _start; },
        get endContainer() { return _end; },
        get collapsed() { return _start === _end; },
        selectNode(n) { _start = n; _end = n; },
        selectNodeContents(n) { _start = n; _end = n; },
        setStart(n) { _start = n; },
        setEnd(n) { _end = n; },
        collapse(toStart) { if (toStart) _end = _start; else _start = _end; },
        getBoundingClientRect() { return _start && _start.getBoundingClientRect ? _start.getBoundingClientRect() : { x: 0, y: 0, left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 }; },
        cloneContents() { const f = new DocumentFragment(); if (_start && _start.outerHTML) { const d = document.createElement("div"); d.innerHTML = _start.innerHTML || ""; f.appendChild(d); } return f; },
        toString() { return _start ? (_start.textContent || "") : ""; },
      };
    },
    get styleSheets() {
      return document.querySelectorAll("style").map((el, i) => ({
        index: i,
        ownerNode: el,
        cssRules: [],
        insertRule() { return 0; },
        deleteRule() {},
      }));
    },
    write: (...parts) => { __call("docWrite", { html: parts.join("") }); },
    writeln: (...parts) => { __call("docWrite", { html: parts.join("") + "\n" }); },
    addEventListener: (type, fn, opts) => __addListener(-2, String(type), fn, opts),
    removeEventListener: (type, fn) => __removeListener(-2, String(type), fn),
    dispatchEvent: (ev) => { ev.target = document; __fireSingle(-2, document, ev); return !ev.defaultPrevented; },
  };

  class DOMParser {
    parseFromString(str) {
      const html = __call("parseHtml", { html: String(str) });
      return {
        documentElement: { outerHTML: html, innerHTML: html },
        body: { innerHTML: html, outerHTML: html },
        querySelector: () => null,
        querySelectorAll: () => [],
      };
    }
  }

  const console = {
    log: (...a) => __call("console", { level: "log", text: a.map(String).join(" ") }),
    info: (...a) => __call("console", { level: "info", text: a.map(String).join(" ") }),
    warn: (...a) => __call("console", { level: "warning", text: a.map(String).join(" ") }),
    error: (...a) => __call("console", { level: "error", text: a.map(String).join(" ") }),
    debug: (...a) => __call("console", { level: "debug", text: a.map(String).join(" ") }),
  };

  function __toBytes(data) {
    return data instanceof ArrayBuffer
      ? new Uint8Array(data)
      : ArrayBuffer.isView(data)
        ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength)
        : __utf8Enc.encode(String(data ?? ""));
  }
  const crypto = {
    randomUUID: () => __call("randomUUID"),
    getRandomValues(arr) {
      if (!arr || typeof arr.byteLength !== "number") throw new TypeError("expected TypedArray");
      const bytes = __call("randomBytes", { len: arr.byteLength }) || [];
      const u8 = new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength);
      for (let i = 0; i < u8.length && i < bytes.length; i++) u8[i] = bytes[i];
      return arr;
    },
    subtle: {
      async digest(algorithm, data) {
        const algo = typeof algorithm === "string" ? algorithm : (algorithm && algorithm.name) || "";
        const res = __call("cryptoDigest", { algo, dataB64: __bytesToBase64(__toBytes(data)) });
        if (!res || !res.ok) throw new Error((res && res.error) || "digest failed");
        return __base64ToBytes(res.b64).buffer;
      },
      async importKey(format, keyData, algorithm, extractable, usages) {
        if (format !== "raw") throw new Error("only raw importKey supported");
        const algoObj = typeof algorithm === "string" ? { name: algorithm } : Object.assign({}, algorithm);
        const raw = new Uint8Array(__toBytes(keyData));
        return { type: "secret", extractable: !!extractable, algorithm: algoObj, usages: Array.from(usages || []), _raw: raw };
      },
      async generateKey(algorithm, extractable, usages) {
        const algoObj = typeof algorithm === "string" ? { name: algorithm } : Object.assign({}, algorithm);
        const n = (algoObj.name || "").toUpperCase();
        const byteLen = n === "AES-GCM" ? ((algoObj.length || 256) / 8) : 32;
        const raw = new Uint8Array(byteLen);
        crypto.getRandomValues(raw);
        return { type: "secret", extractable: !!extractable, algorithm: algoObj, usages: Array.from(usages || []), _raw: raw };
      },
      async exportKey(format, key) {
        if (format !== "raw" || !key || !key._raw) throw new Error("unsupported exportKey");
        return key._raw.slice().buffer;
      },
      async sign(algorithm, key, data) {
        const name = (typeof algorithm === "string" ? algorithm : (algorithm && algorithm.name) || (key && key.algorithm && key.algorithm.name) || "").toUpperCase();
        if (name !== "HMAC") throw new Error("unsupported sign algorithm: " + name);
        const h = (key && key.algorithm && key.algorithm.hash);
        const hash = typeof h === "string" ? h : (h && h.name) || "SHA-256";
        const res = __call("cryptoHmac", { op: "sign", hash, keyB64: __bytesToBase64(key._raw), dataB64: __bytesToBase64(__toBytes(data)) });
        if (!res || !res.ok) throw new Error((res && res.error) || "hmac sign failed");
        return __base64ToBytes(res.b64).buffer;
      },
      async verify(algorithm, key, sig, data) {
        const name = (typeof algorithm === "string" ? algorithm : (algorithm && algorithm.name) || (key && key.algorithm && key.algorithm.name) || "").toUpperCase();
        if (name !== "HMAC") throw new Error("unsupported verify algorithm: " + name);
        const h = (key && key.algorithm && key.algorithm.hash);
        const hash = typeof h === "string" ? h : (h && h.name) || "SHA-256";
        const res = __call("cryptoHmac", { op: "verify", hash, keyB64: __bytesToBase64(key._raw), dataB64: __bytesToBase64(__toBytes(data)), sigB64: __bytesToBase64(__toBytes(sig)) });
        return !!(res && res.ok && res.valid);
      },
      async encrypt(algorithm, key, data) {
        const name = ((algorithm && algorithm.name) || "").toUpperCase();
        if (name !== "AES-GCM") throw new Error("unsupported encrypt algorithm: " + name);
        const aadB64 = algorithm.additionalData ? __bytesToBase64(__toBytes(algorithm.additionalData)) : "";
        const res = __call("cryptoAesGcm", { op: "encrypt", keyB64: __bytesToBase64(key._raw), ivB64: __bytesToBase64(__toBytes(algorithm.iv)), aadB64, dataB64: __bytesToBase64(__toBytes(data)) });
        if (!res || !res.ok) throw new Error((res && res.error) || "aes-gcm encrypt failed");
        return __base64ToBytes(res.b64).buffer;
      },
      async decrypt(algorithm, key, data) {
        const name = ((algorithm && algorithm.name) || "").toUpperCase();
        if (name !== "AES-GCM") throw new Error("unsupported decrypt algorithm: " + name);
        const aadB64 = algorithm.additionalData ? __bytesToBase64(__toBytes(algorithm.additionalData)) : "";
        const res = __call("cryptoAesGcm", { op: "decrypt", keyB64: __bytesToBase64(key._raw), ivB64: __bytesToBase64(__toBytes(algorithm.iv)), aadB64, dataB64: __bytesToBase64(__toBytes(data)) });
        if (!res || !res.ok) throw new Error((res && res.error) || "aes-gcm decrypt failed");
        return __base64ToBytes(res.b64).buffer;
      },
    },
  };

  const __perfEntries = [];
  const __perfObservers = new Set();
  const performance = {
    now: () => __call("perfNow"),
    timeOrigin: Date.now(),
    mark(name) {
      const e = { name: String(name), entryType: "mark", startTime: __call("perfNow"), duration: 0 };
      __perfEntries.push(e);
      for (const po of __perfObservers) po._notify([e]);
      return e;
    },
    measure(name, startMark, endMark) {
      const find = (m) => { for (let i = __perfEntries.length - 1; i >= 0; i--) if (__perfEntries[i].name === m) return __perfEntries[i].startTime; return 0; };
      const st = startMark ? find(startMark) : 0;
      const en = endMark ? find(endMark) : __call("perfNow");
      const e = { name: String(name), entryType: "measure", startTime: st, duration: Math.max(0, en - st) };
      __perfEntries.push(e);
      for (const po of __perfObservers) po._notify([e]);
      return e;
    },
    getEntries() { return __perfEntries.slice(); },
    getEntriesByType(t) { return __perfEntries.filter((e) => e.entryType === t); },
    getEntriesByName(n) { return __perfEntries.filter((e) => e.name === n); },
    clearMarks(n) { for (let i = __perfEntries.length - 1; i >= 0; i--) if (__perfEntries[i].entryType === "mark" && (!n || __perfEntries[i].name === n)) __perfEntries.splice(i, 1); },
    clearMeasures(n) { for (let i = __perfEntries.length - 1; i >= 0; i--) if (__perfEntries[i].entryType === "measure" && (!n || __perfEntries[i].name === n)) __perfEntries.splice(i, 1); },
  };
  class PerformanceObserver {
    constructor(cb) { this._cb = cb; this._types = []; }
    observe(opts = {}) { this._types = opts.entryTypes || (opts.type ? [opts.type] : []); __perfObservers.add(this); }
    disconnect() { __perfObservers.delete(this); }
    takeRecords() { return []; }
    _notify(items) {
      const matched = this._types.length ? items.filter((e) => this._types.includes(e.entryType)) : items;
      if (matched.length && typeof this._cb === "function") {
        Promise.resolve().then(() => this._cb({ getEntries: () => matched }, this));
      }
    }
  }

  const chrome = {
    runtime: {},
    app: { isInstalled: false },
    csi: () => ({}),
    loadTimes: () => ({}),
  };

  function matchMedia(query) {
    const q = String(query || "").toLowerCase();
    const env = __call("env");
    const w = env.width;
    const h = env.height;
    let matches = false;
    const minW = q.match(/min-width\s*:\s*(\d+)px/);
    const maxW = q.match(/max-width\s*:\s*(\d+)px/);
    const minH = q.match(/min-height\s*:\s*(\d+)px/);
    const maxH = q.match(/max-height\s*:\s*(\d+)px/);
    if (minW || maxW || minH || maxH) {
      matches = (!minW || w >= Number(minW[1]))
        && (!maxW || w <= Number(maxW[1]))
        && (!minH || h >= Number(minH[1]))
        && (!maxH || h <= Number(maxH[1]));
    } else if (q.includes("prefers-color-scheme: dark")) {
      matches = !!env.prefersDark;
    } else if (q.includes("prefers-color-scheme: light")) {
      matches = !env.prefersDark;
    } else if (q.includes("orientation: landscape")) {
      matches = w >= h;
    } else if (q.includes("orientation: portrait")) {
      matches = h > w;
    } else if (q.trim() === "print") {
      matches = !!env.printMedia;
    } else if (q.trim() === "screen") {
      matches = !env.printMedia;
    }
    return {
      media: query,
      matches,
      onchange: null,
      addListener() {},
      removeListener() {},
      addEventListener() {},
      removeEventListener() {},
    };
  }

  function getComputedStyle(el) {
    if (!el || el.__domNodeId === undefined) return {};
    const st = __call("computedStyle", { id: el.__domNodeId }) || {};
    st.getPropertyValue = (k) => st[String(k)] || st[__toCamel(String(k))] || "";
    return st;
  }

  function setTimeout(fn, delay = 0, ...args) {
    const id = __nextTimerId++;
    if (typeof fn === "function") {
      __timers.push({ id, fn, args, delay: Number(delay) || 0, interval: false, runs: 0 });
    }
    return id;
  }
  function clearTimeout(id) { __clearedTimers.add(id); }
  function setInterval(fn, delay = 0, ...args) {
    const id = __nextTimerId++;
    if (typeof fn === "function") {
      __timers.push({ id, fn, args, delay: Number(delay) || 0, interval: true, runs: 0 });
    }
    return id;
  }
  function clearInterval(id) { __clearedTimers.add(id); }
  function queueMicrotask(fn) { Promise.resolve().then(fn); }
  function requestAnimationFrame(fn) { return setTimeout(() => fn(performance.now()), 16); }
  function cancelAnimationFrame(id) { clearTimeout(id); }

  function structuredClone(val, seen = new WeakMap()) {
    if (val === null || typeof val !== "object") return val;
    if (seen.has(val)) return seen.get(val);
    if (val instanceof Date) return new Date(val.getTime());
    if (val instanceof RegExp) return new RegExp(val.source, val.flags);
    if (val instanceof ArrayBuffer) return val.slice(0);
    if (ArrayBuffer.isView(val)) {
      const copy = new Uint8Array(val.buffer.slice(val.byteOffset, val.byteOffset + val.byteLength));
      return new val.constructor(copy.buffer);
    }
    if (val instanceof Map) {
      const m = new Map(); seen.set(val, m);
      for (const [k, v] of val.entries()) m.set(structuredClone(k, seen), structuredClone(v, seen));
      return m;
    }
    if (val instanceof Set) {
      const s = new Set(); seen.set(val, s);
      for (const v of val.values()) s.add(structuredClone(v, seen));
      return s;
    }
    if (Array.isArray(val)) {
      const a = []; seen.set(val, a);
      for (let i = 0; i < val.length; i++) a[i] = structuredClone(val[i], seen);
      return a;
    }
    const o = {}; seen.set(val, o);
    for (const k of Object.keys(val)) o[k] = structuredClone(val[k], seen);
    return o;
  }

  // ---------- Origin-Scoped IndexedDB ----------
  class IDBKeyRange {
    constructor(lower, upper, lowerOpen, upperOpen) {
      this.lower = lower; this.upper = upper;
      this.lowerOpen = !!lowerOpen; this.upperOpen = !!upperOpen;
    }
    includes(k) {
      if (this.lower !== undefined && (this.lowerOpen ? !(k > this.lower) : !(k >= this.lower))) return false;
      if (this.upper !== undefined && (this.upperOpen ? !(k < this.upper) : !(k <= this.upper))) return false;
      return true;
    }
    static only(v) { return new IDBKeyRange(v, v, false, false); }
    static lowerBound(l, o = false) { return new IDBKeyRange(l, undefined, o, true); }
    static upperBound(u, o = false) { return new IDBKeyRange(undefined, u, true, o); }
    static bound(l, u, lo = false, uo = false) { return new IDBKeyRange(l, u, lo, uo); }
  }
  class __IDBRequest {
    constructor() { this.result = undefined; this.error = null; this.readyState = "pending"; this.onsuccess = null; this.onerror = null; this._l = {}; }
    addEventListener(t, fn) { (this._l[t] = this._l[t] || []).push(fn); }
    _emit(t) {
      const ev = { type: t, target: this };
      if (typeof this["on" + t] === "function") this["on" + t](ev);
      for (const fn of (this._l[t] || [])) fn(ev);
    }
    _resolve(val) {
      Promise.resolve().then(() => { this.readyState = "done"; this.result = val; this._emit("success"); });
    }
    _reject(err) {
      Promise.resolve().then(() => { this.readyState = "done"; this.error = err; this._emit("error"); });
    }
  }
  function __idbCommit(db) {
    __call("idbSave", { name: db.name, data: db._data });
  }
  class __IDBObjectStore {
    constructor(db, name) { this._db = db; this.name = name; }
    _store() { return this._db._data.stores[this.name]; }
    get keyPath() { return this._store().keyPath; }
    _keyFor(val, key) {
      if (key !== undefined) return String(key);
      if (this.keyPath && val && typeof val === "object") return String(val[this.keyPath]);
      const st = this._store();
      st.autoSeq = (st.autoSeq || 0) + 1;
      return String(st.autoSeq);
    }
    put(val, key) {
      const req = new __IDBRequest();
      const k = this._keyFor(val, key);
      this._store().records[k] = structuredClone(val);
      __idbCommit(this._db);
      req._resolve(k);
      return req;
    }
    add(val, key) {
      const req = new __IDBRequest();
      const k = this._keyFor(val, key);
      if (k in this._store().records) { req._reject(new Error("ConstraintError: key already exists")); return req; }
      this._store().records[k] = structuredClone(val);
      __idbCommit(this._db);
      req._resolve(k);
      return req;
    }
    get(key) {
      const req = new __IDBRequest();
      const recs = this._store().records;
      const k = String(key);
      req._resolve(k in recs ? structuredClone(recs[k]) : undefined);
      return req;
    }
    delete(key) {
      const req = new __IDBRequest();
      delete this._store().records[String(key)];
      __idbCommit(this._db);
      req._resolve(undefined);
      return req;
    }
    clear() {
      const req = new __IDBRequest();
      this._store().records = {};
      __idbCommit(this._db);
      req._resolve(undefined);
      return req;
    }
    getAll(query) {
      const req = new __IDBRequest();
      const recs = this._store().records;
      const out = [];
      for (const k of Object.keys(recs)) {
        if (!query || (query instanceof IDBKeyRange ? query.includes(k) : String(query) === k)) {
          out.push(structuredClone(recs[k]));
        }
      }
      req._resolve(out);
      return req;
    }
    getAllKeys() { const req = new __IDBRequest(); req._resolve(Object.keys(this._store().records)); return req; }
    count() { const req = new __IDBRequest(); req._resolve(Object.keys(this._store().records).length); return req; }
    createIndex() { return {}; }
    openCursor() {
      const req = new __IDBRequest();
      const entries = Object.entries(this._store().records);
      let i = 0;
      const step = () => {
        if (i >= entries.length) { req._resolve(null); return; }
        const [key, value] = entries[i++];
        req._resolve({ key, primaryKey: key, value: structuredClone(value), continue: step });
      };
      step();
      return req;
    }
  }
  class __IDBDatabase {
    constructor(name, data) { this.name = name; this._data = data; }
    get version() { return this._data.version; }
    get objectStoreNames() { return Object.keys(this._data.stores); }
    createObjectStore(name, opts = {}) {
      if (!this._data.stores[name]) {
        this._data.stores[name] = { keyPath: opts.keyPath || null, autoIncrement: !!opts.autoIncrement, autoSeq: 0, records: {} };
        __idbCommit(this);
      }
      return new __IDBObjectStore(this, name);
    }
    deleteObjectStore(name) { delete this._data.stores[name]; __idbCommit(this); }
    transaction(names) {
      const list = Array.isArray(names) ? names : [names];
      const tx = {
        objectStoreNames: list, oncomplete: null, onerror: null,
        objectStore: (n) => new __IDBObjectStore(this, String(n)),
        abort() {},
        commit() { if (typeof tx.oncomplete === "function") tx.oncomplete({ type: "complete" }); },
      };
      Promise.resolve().then(() => { if (typeof tx.oncomplete === "function") tx.oncomplete({ type: "complete" }); });
      return tx;
    }
    close() {}
  }
  const indexedDB = {
    open(name, version) {
      const req = new __IDBRequest();
      req.onupgradeneeded = null;
      const existing = __call("idbLoad", { name: String(name) });
      const prevVer = existing ? (existing.version || 1) : 0;
      const nextVer = version !== undefined ? Number(version) : (prevVer || 1);
      const data = existing || { version: nextVer, stores: {} };
      const needUpgrade = !existing || nextVer > prevVer;
      if (needUpgrade) data.version = nextVer;
      const db = new __IDBDatabase(String(name), data);
      Promise.resolve().then(() => {
        req.result = db;
        if (needUpgrade) {
          __idbCommit(db);
          req._emit("upgradeneeded");
        }
        req.readyState = "done";
        req._emit("success");
      });
      return req;
    },
    deleteDatabase(name) {
      const req = new __IDBRequest();
      __call("idbDelete", { name: String(name) });
      req._resolve(undefined);
      return req;
    },
    databases() { return Promise.resolve(__call("idbList") || []); },
  };

  // ---------- Origin-Scoped CacheStorage ----------
  class __Cache {
    constructor(name) { this._name = String(name); }
    _load() { return __call("cacheLoad", { name: this._name }) || {}; }
    _save(map) { __call("cacheSave", { name: this._name, data: map }); }
    _key(req) { return typeof req === "string" ? req : (req && req.url) || String(req); }
    async put(req, resp) {
      const map = this._load();
      const bodyText = resp && resp.clone ? await resp.clone().text() : (resp && resp.bodyText) || "";
      const hdrs = {};
      if (resp && resp.headers && resp.headers.forEach) resp.headers.forEach((v, k) => { hdrs[k] = v; });
      map[this._key(req)] = { status: (resp && resp.status) || 200, statusText: (resp && resp.statusText) || "OK", headers: hdrs, body: bodyText };
      this._save(map);
    }
    async add(req) { const r = await fetch(req); await this.put(req, r); }
    async addAll(reqs) { for (const r of reqs) await this.add(r); }
    async match(req) {
      const entry = this._load()[this._key(req)];
      return entry ? new Response(entry.body, { status: entry.status, statusText: entry.statusText, headers: entry.headers }) : undefined;
    }
    async matchAll(req) {
      if (req !== undefined) { const m = await this.match(req); return m ? [m] : []; }
      return Object.values(this._load()).map((e) => new Response(e.body, { status: e.status, statusText: e.statusText, headers: e.headers }));
    }
    async delete(req) {
      const map = this._load();
      const k = this._key(req);
      const had = k in map;
      delete map[k];
      if (had) this._save(map);
      return had;
    }
    async keys() { return Object.keys(this._load()).map((u) => new Request(u)); }
  }
  const caches = {
    async open(name) {
      const c = new __Cache(name);
      if (!__call("cacheLoad", { name: String(name) })) c._save({});
      return c;
    },
    async has(name) { return (__call("cacheKeys") || []).includes(String(name)); },
    async delete(name) { return !!__call("cacheDelete", { name: String(name) }); },
    async keys() { return __call("cacheKeys") || []; },
    async match(req) {
      for (const name of (__call("cacheKeys") || [])) {
        const hit = await new __Cache(name).match(req);
        if (hit) return hit;
      }
      return undefined;
    },
  };

  // ---------- BroadcastChannel ----------
  const __channels = new Map();
  class BroadcastChannel {
    constructor(name) {
      this.name = String(name);
      this.onmessage = null;
      this._l = [];
      let set = __channels.get(this.name);
      if (!set) { set = new Set(); __channels.set(this.name, set); }
      set.add(this);
    }
    postMessage(data) {
      const payload = structuredClone(data);
      const peers = __channels.get(this.name);
      if (!peers) return;
      Promise.resolve().then(() => {
        for (const p of peers) {
          if (p === this) continue;
          const ev = new MessageEvent("message", { data: structuredClone(payload), origin: __call("env").origin });
          if (typeof p.onmessage === "function") p.onmessage(ev);
          for (const fn of p._l) fn(ev);
        }
      });
    }
    addEventListener(t, fn) { if (t === "message") this._l.push(fn); }
    removeEventListener(t, fn) { if (t === "message") this._l = this._l.filter((f) => f !== fn); }
    close() { const s = __channels.get(this.name); if (s) s.delete(this); }
  }

  // ---------- Live WebSocket & Server-Sent Events (EventSource) ----------
  const __activeSockets = new Set();
  class WebSocket {
    constructor(url) {
      this.url = String(url);
      this.readyState = 0;
      this.binaryType = "arraybuffer";
      this.onopen = null; this.onmessage = null; this.onerror = null; this.onclose = null;
      this._l = {};
      const res = __call("wsOpen", { url: this.url });
      if (!res || !res.ok) {
        this._id = 0;
        this.readyState = 3;
        Promise.resolve().then(() => {
          this._emit("error", new Event("error"));
          this._emit("close", Object.assign(new Event("close"), { code: 1006, reason: (res && res.error) || "connect failed", wasClean: false }));
        });
      } else {
        this._id = res.id;
        this.url = res.url || this.url;
        this._opened = false;
        __activeSockets.add(this);
      }
    }
    addEventListener(t, fn) { (this._l[t] = this._l[t] || []).push(fn); }
    removeEventListener(t, fn) { this._l[t] = (this._l[t] || []).filter((f) => f !== fn); }
    _emit(t, ev) {
      if (typeof this["on" + t] === "function") this["on" + t](ev);
      for (const fn of (this._l[t] || [])) fn(ev);
    }
    _poll() {
      if (!this._id) return;
      const st = __call("wsPoll", { id: this._id });
      if (!st) return;
      if (!this._opened && (st.ready_state === 1 || (st.messages && st.messages.length))) {
        this._opened = true;
        this.readyState = 1;
        this._emit("open", new Event("open"));
      }
      for (const m of (st.messages || [])) {
        const data = m.is_binary ? __base64ToBytes(m.data).buffer : m.data;
        this._emit("message", new MessageEvent("message", { data, origin: this.url }));
      }
      if (st.error && !this._errored) {
        this._errored = true;
        this._emit("error", new Event("error"));
      }
      if (st.ready_state === 3 && this.readyState !== 3) {
        this.readyState = 3;
        __activeSockets.delete(this);
        this._emit("close", Object.assign(new Event("close"), { code: st.close_code || 1000, reason: st.close_reason || "", wasClean: st.close_code === 1000 }));
      }
    }
    send(data) {
      if (this.readyState !== 1) this._poll();
      const isBin = data instanceof ArrayBuffer || ArrayBuffer.isView(data);
      const payload = isBin ? __bytesToBase64(__toBytes(data)) : String(data);
      const res = __call("wsSend", { id: this._id, data: payload, isBinary: isBin });
      if (!res || !res.ok) throw new Error((res && res.error) || "ws send failed");
    }
    close() {
      if (this._id) __call("wsClose", { id: this._id });
      this.readyState = 3;
      __activeSockets.delete(this);
    }
  }
  WebSocket.CONNECTING = 0; WebSocket.OPEN = 1; WebSocket.CLOSING = 2; WebSocket.CLOSED = 3;

  class EventSource {
    constructor(url) {
      this.url = String(url);
      this.readyState = 0;
      this.onopen = null; this.onmessage = null; this.onerror = null;
      this._l = {};
      fetch(this.url, { headers: { Accept: "text/event-stream" } }).then(async (resp) => {
        if (!resp.ok) { this.readyState = 2; this._emit("error", new Event("error")); return; }
        this.readyState = 1;
        this._emit("open", new Event("open"));
        const text = await resp.text();
        let evName = "message", dataLines = [], lastId = "";
        for (const rawLine of text.split(/\r?\n/)) {
          if (rawLine === "") {
            if (dataLines.length) {
              this._emit(evName, Object.assign(new MessageEvent(evName, { data: dataLines.join("\n"), origin: this.url }), { lastEventId: lastId }));
              evName = "message"; dataLines = [];
            }
          } else if (rawLine.startsWith("data:")) {
            dataLines.push(rawLine.slice(5).replace(/^ /, ""));
          } else if (rawLine.startsWith("event:")) {
            evName = rawLine.slice(6).trim() || "message";
          } else if (rawLine.startsWith("id:")) {
            lastId = rawLine.slice(3).trim();
          }
        }
        this.readyState = 2;
      }).catch(() => { this.readyState = 2; this._emit("error", new Event("error")); });
    }
    addEventListener(t, fn) { (this._l[t] = this._l[t] || []).push(fn); }
    removeEventListener(t, fn) { this._l[t] = (this._l[t] || []).filter((f) => f !== fn); }
    _emit(t, ev) {
      if (typeof this["on" + t] === "function") this["on" + t](ev);
      for (const fn of (this._l[t] || [])) fn(ev);
    }
    close() { this.readyState = 2; }
  }
  EventSource.CONNECTING = 0; EventSource.OPEN = 1; EventSource.CLOSED = 2;

  if (!Promise.withResolvers) {
    Promise.withResolvers = function () {
      let resolve, reject;
      const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
      return { promise, resolve, reject };
    };
  }
  if (!URL.canParse) {
    URL.canParse = function (u, base) {
      try { new URL(u, base); return true; } catch { return false; }
    };
  }
  if (!AbortSignal.timeout) {
    AbortSignal.timeout = function (ms) {
      const c = new AbortController();
      setTimeout(() => c.abort(new Error("TimeoutError")), ms);
      return c.signal;
    };
  }
  if (!AbortSignal.any) {
    AbortSignal.any = function (signals) {
      const c = new AbortController();
      for (const s of signals || []) {
        if (s && s.aborted) { c.abort(s.reason); break; }
        if (s && s.addEventListener) s.addEventListener("abort", () => c.abort(s.reason));
      }
      return c.signal;
    };
  }

  function alert(msg) { __call("dialog", { kind: "alert", message: String(msg ?? "") }); }
  function confirm(msg) { return !!__call("dialog", { kind: "confirm", message: String(msg ?? "") }).accepted; }
  function prompt(msg, def = "") { return __call("dialog", { kind: "prompt", message: String(msg ?? ""), default: String(def ?? "") }).text; }

  function btoa(s) { return __call("btoa", { text: String(s) }); }
  function atob(s) { return __call("atob", { text: String(s) }); }

  // Internal event-loop pump invoked by Rust between script tags & after evaluation
  globalThis.__neroFlushMutations = function () {
    if (__observers.size === 0) {
      __call("drainMutations");
      return;
    }
    const recs = __call("drainMutations") || [];
    if (recs.length === 0) return;
    for (const obs of __observers) obs._deliver(recs);
  };

  globalThis.__neroDrainTimers = function (maxSteps) {
    let executed = 0;
    while (__timers.length > 0 && executed < maxSteps) {
      __timers.sort((a, b) => a.delay - b.delay);
      const t = __timers.shift();
      if (__clearedTimers.has(t.id)) continue;
      executed++;
      try { t.fn(...t.args); } catch (e) { __call("console", { level: "error", text: String(e && e.stack || e) }); }
      if (t.interval && !__clearedTimers.has(t.id) && t.runs < 3) {
        t.runs++;
        __timers.push(t);
      }
      globalThis.__neroFlushMutations();
    }
    if (__activeSockets.size > 0) {
      for (const ws of Array.from(__activeSockets)) ws._poll();
    }
  };

  globalThis.__neroDispatchDomEvent = function (nodeId, type, init) {
    const el = __wrapNode(nodeId);
    if (!el) return true;
    const ev = new Event(String(type), Object.assign({ bubbles: true, cancelable: true }, init || {}));
    return el.dispatchEvent(ev);
  };

  globalThis.__neroRegisterBinding = function (name) {
    const bn = String(name);
    globalThis[bn] = function (payload) {
      __call("bindingCall", { name: bn, payload: String(payload ?? "") });
    };
  };

  globalThis.__neroDispatchLifecycle = function (kind) {
    if (kind === "DOMContentLoaded") {
      __docReadyState = "interactive";
      const ev = new Event("DOMContentLoaded", { bubbles: true });
      document.dispatchEvent(ev);
      window.dispatchEvent(ev);
    } else if (kind === "load") {
      __docReadyState = "complete";
      const ev = new Event("load");
      window.dispatchEvent(ev);
      if (typeof window.onload === "function") window.onload(ev);
    }
  };

  globalThis.__neroFormatResult = function (val) {
    if (val === undefined) return JSON.stringify({ type: "undefined" });
    if (val === null) return JSON.stringify({ type: "object", subtype: "null", value: null, description: "null" });
    if (typeof val === "function") return JSON.stringify({ type: "function", description: val.toString().slice(0, 120) });
    if (typeof val === "bigint") return JSON.stringify({ type: "bigint", description: val.toString() + "n", value: val.toString() });
    if (typeof val === "symbol") return JSON.stringify({ type: "symbol", description: val.toString() });
    if (val instanceof Element) {
      return JSON.stringify({ type: "object", subtype: "node", value: { backendNodeId: val.__domNodeId }, description: `Element#${val.__domNodeId}` });
    }
    if (Array.isArray(val)) return JSON.stringify({ type: "object", subtype: "array", value: val, description: "Array" });
    if (typeof val === "object") {
      try { return JSON.stringify({ type: "object", value: JSON.parse(JSON.stringify(val)), description: "Object" }); }
      catch { return JSON.stringify({ type: "object", value: String(val), description: "Object" }); }
    }
    if (typeof val === "number") {
      if (Number.isNaN(val)) return JSON.stringify({ type: "number", description: "NaN", value: null });
      if (!Number.isFinite(val)) return JSON.stringify({ type: "number", description: String(val), value: null });
      return JSON.stringify({ type: "number", value: val, description: String(val) });
    }
    return JSON.stringify({ type: typeof val, value: val, description: String(val) });
  };

  const window = globalThis;
  Object.assign(globalThis, {
    window,
    self: window,
    top: window,
    parent: window,
    document,
    navigator,
    location,
    history,
    screen,
    console,
    localStorage,
    sessionStorage,
    performance,
    chrome,
    crypto,
    innerWidth: __env.width,
    innerHeight: __env.height,
    outerWidth: __env.width,
    outerHeight: __env.height,
    devicePixelRatio: __env.dsf,
    get scrollX() { return __call("env").scrollX || 0; },
    get scrollY() { return __call("env").scrollY || 0; },
    scrollTo: (x, y) => {
      if (typeof x === "object" && x) __call("scrollTo", { x: Number(x.left) || 0, y: Number(x.top) || 0 });
      else __call("scrollTo", { x: Number(x) || 0, y: Number(y) || 0 });
    },
    addEventListener: (type, fn, opts) => __addListener(-1, String(type), fn, opts),
    removeEventListener: (type, fn) => __removeListener(-1, String(type), fn),
    dispatchEvent: (ev) => { ev.target = window; __fireSingle(-1, window, ev); return !ev.defaultPrevented; },
    matchMedia,
    getComputedStyle,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    queueMicrotask,
    requestAnimationFrame,
    cancelAnimationFrame,
    structuredClone,
    alert,
    confirm,
    prompt,
    btoa,
    atob,
    fetch,
    XMLHttpRequest,
    Headers,
    Request,
    Response,
    Blob,
    FormData,
    AbortController,
    AbortSignal,
    URL,
    URLSearchParams,
    TextEncoder,
    TextDecoder,
    Event,
    CustomEvent,
    Element,
    HTMLElement: Element,
    Node: Element,
    DocumentFragment,
    MutationObserver,
    ResizeObserver,
    IntersectionObserver,
    DOMParser,
    MessageEvent,
    customElements,
    postMessage,
    indexedDB,
    IDBKeyRange,
    caches,
    BroadcastChannel,
    WebSocket,
    EventSource,
    PerformanceObserver,
    visualViewport: {
      width: __env.width,
      height: __env.height,
      offsetLeft: 0,
      offsetTop: 0,
      pageLeft: 0,
      pageTop: 0,
      scale: 1,
      addEventListener() {},
      removeEventListener() {},
    },
    getSelection: () => ({ rangeCount: 0, anchorNode: null, focusNode: null, toString: () => "", removeAllRanges() {}, addRange() {} }),
  });
  Object.defineProperty(globalThis, "frames", {
    configurable: true,
    get() { return document.querySelectorAll("iframe").map((el) => el.contentWindow); },
  });
  Object.defineProperty(globalThis, "length", {
    configurable: true,
    get() { return document.querySelectorAll("iframe").length; },
  });
})();
