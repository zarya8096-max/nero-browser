<div dir="rtl">

# 🚀 Nero Browser — مرورگر فوق‌سبک Rust مخصوص ربات‌ها و ایجنت‌های هوش مصنوعی

**[English README](README.md)** | **فارسی**

**هزاران تب همزمان، با مصرف رم زیر ۱ گیگابایت — همراه با کیفیت، ساختار و پروتکل‌های کرومیوم.**

[![Rust](https://img.shields.io/badge/rust-2021-orange.svg)](https://www.rust-lang.org/)
[![Version](https://img.shields.io/badge/version-v1.0.0-purple.svg)](Cargo.toml)
[![Protocol](https://img.shields.io/badge/CDP-v1.3%20%2B%20MCP-blue.svg)](docs/CDP_COMPATIBILITY.md)
[![Tests](https://img.shields.io/badge/tests-68%2B%20passing-brightgreen.svg)](.github/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

---

## 🎯 چرا Nero Browser ساخته شد؟

مرورگرهای معمولی مثل Chromium / Chrome برای نمایش گرافیک ۶۰ فریم‌برثانیه روی مانیتور انسان طراحی شده‌اند؛ بنابراین هر تب به‌طور میانگین **۱۵۰ تا ۴۰۰ مگابایت رم** مصرف می‌کند (پروسه Blink، یک V8 Isolate کامل، بافرهای گرافیکی Skia و درخت‌های سنگین DOM). اگر بخواهید فقط **۱٬۰۰۰ تب همزمان** با کرومیوم باز کنید به **بیش از ۱۵۰ گیگابایت رم** نیاز دارید!

اما ربات‌ها و ایجنت‌های هوش مصنوعی نیازی به رندر ۴K روی کارت گرافیک ندارند؛ آن‌ها به **هوش، ساختار و استانداردهای کرومیوم** در مقیاس بالا نیاز دارند:

- ✅ **۱۰٬۰۰۰ تب همزمان پارس‌شده در تنها `61.50 MB` رم واقعی (`5.78 KB` دلتای RSS به ازای هر تب!)** با سرعت **`6,330–6,503` تب/ثانیه** و **۲۰۰ صفحه واقعی ۱+ مگابایتی ویکی‌پدیا در `151.79 MB` رم!**
- ✅ **بودجه نرم و تطبیقی رم (`--max-memory-mb 0` = ۲۵٪ رم سیستم بین ۱ تا ۴ گیگابایت)** به‌همراه `LiveJS <= 48`، هیپ JS تا `128 MB`، سقف `96` fetch و کَش‌های محدود `64 MB` برای HTTP و تصاویر — کم‌مصرف به‌واسطه معماری، بدون خفه‌کردن سایت‌های مدرن!
- ✅ **سازگار با استانداردهای کرومیوم:** Chrome DevTools Protocol v1.3 در **۱۷ دامنه** (شامل `Target.setAutoAttach` flatten، `Emulation.setEmulatedMedia`، `Runtime.addBinding`، `DOM.getContentQuads`، `CSS.getMatchedStylesForNode`، `Page.getResourceTree` و `Nero.saveProfile`) + درخت دسترسی `AXTree` + هدرهای دقیق Chrome 134
- ✅ **ساخته‌شده برای ایجنت‌های AI:** سرور بومی **MCP** با **۲۹ ابزار** (شامل مشاهده عکس، `browser_wait`، `browser_frames`، `browser_pdf`، `browser_save_profile`، `browser_console`، جست‌وجوی وب و ماکروهای چندمرحله‌ای!) + [Dockerfile](Dockerfile) و راهنمای دیپلوی [docs/PRODUCTION.md](docs/PRODUCTION.md)
- ✅ **مقاله‌خوان فوق‌سریع + جست‌وجوی وب و تصاویر با دقت بالا** (`wikipedia` فارسی/جهانی، `hn`، `arxiv`، `wikimedia`، `nasa`، و جست‌وجوی داخلی ناوگان تب‌ها)

---

## 📊 بنچمارک واقعی (اندازه‌گیری OS RSS زنده)

تست‌شده روی صفحات کامل HTML5 (هر صفحه شامل CSS، JSON-LD، OpenGraph، فرم جستجو، جدول، المان‌های مخفی `display: none` و ۲۹ المان تعاملی `@ref`):

| تعداد تب باز همزمان | مصرف رم واقعی (OS RSS) | دلتای RSS هر تب | تقسیم لایه‌ها (Hot / Warm / LZ4-Frozen) | درصد از بودجه خودکار (`1,803 MB`) | وضعیت |
|---:|---:|---:|---|---:|:---:|
| **5,000 تب** | **41.93 MB** | 7.55 KB | 50 / 127 / 4,823 | **2.3%** | ✅ کم‌مصرف |
| **10,000 تب** | **61.50 MB** | **5.78 KB** | 50 / 127 / 9,823 | **3.4%** | ✅ کم‌مصرف |

> حجم باینری Release (`v0.3.0` روی ARM64): **`11 MB`** | سرعت ساخت و پارس تب‌ها: **`6,330` تا `6,503` تب در ثانیه** | زمان اجرای کوئری JS روی DOM: **`~11.9–12.3 ms`**.
>
> **آزمون صفحات واقعی و سنگین (صفحات ۱.۰۵ مگابایتی ویکی‌پدیا با ۱۹٬۴۶۱ گره DOM):**
> - **۵۱ صفحه ۱+ مگابایتی ویکی‌پدیا (فریز‌شده):** فقط **`34.96 MB`** رم واقعی (`293 KB` برای هر صفحه — در برابر ~۱۵ گیگابایت در کرومیوم!)
> - **۲۰۰ صفحه ۱+ مگابایتی ویکی‌پدیا (~۲۱۰ مگابایت HTML خام، ~۳.۹ میلیون گره DOM):** فقط **`151.79 MB`** رم واقعی تحت بودجه ۳۰۰ مگابایتی!

---

## 🧠 چطور چنین مصرف رم پایینی ممکن است؟ (۵ ستون معماری)

1. **Flat Arena DOM (درخت DOM مسطح در ۳ بافر پیوسته):** کل ساختار یک صفحه وب بدون پوینترهای سنگین و هزاران Allocation جداگانه، فقط داخل `nodes`، `attrs` و `text_slab` ذخیره می‌شود.
2. **Global String Interner (اینترن سراسری رشته‌ها):** تگ‌ها و ویژگی‌های پرتکرار مثل `div`, `a`, `class`, `href`, `aria-label` در کل ناوگان تب‌ها فقط **یک بار** با شناسه ۴ بایتی ذخیره می‌شوند (~۸۹ مگابایت صرفه‌جویی در ۱۰ هزار تب).
3. **چرخه عمر سه‌لایه هوشمند (`Hot → Warm → LZ4 Frozen`):**
   - **Hot:** DOM + Style + Layout + AXTree آماده (حداکثر چند ده تب فعال).
   - **Warm:** فقط Arena DOM (Layout و AXTree هنگام نیاز زیر چند میلی‌ثانیه بازسازی می‌شوند).
   - **Frozen:** کل DOM با کدک Pure-Rust LZ4 فشرده شده و به **۳ تا ۱۲ کیلوبایت** می‌رسد و روی هر درخواست به‌صورت شفاف و خودکار بیدار می‌شود!
4. **نشست زنده QuickJS-NG با ۰ بایت رم روی تب‌های Warm/Frozen (`LiveJsSession`):** تب‌های تعاملی فعال (تا سقف `--max-live-js 48`) Closureها، تایمرها، `MutationObserver` و Listenerهای `event.preventDefault()` را بین `navigate`، `click`، `type`/`select` و `eval` زنده نگه می‌دارند؛ به‌محض Eviction LRU یا `freeze()` حافظه JS کاملاً آزاد می‌شود تا هزاران تب بدون سربار باقی بمانند.
5. **کَش‌های اشتراکی با سقف سخت:** استایل‌شیت‌های مشترک با SHA-256 یک بار پارس می‌شوند و کَش تصاویر (`BoundedImageCache`) سقف سخت **۶۴ مگابایت** روی کل ناوگان دارد.

---

## ✨ قابلیت‌های کلیدی

### 1. دقت و سازگاری در سطح کرومیوم
- **پارسر HTML5 و انکدینگ فارسی/جهانی:** پشتیبانی از ۱۴۰+ انتیتی HTML5 (از جمله نیم‌فاصله `&zwnj;`)، دیکودر Pure-Rust برای **UTF-8 / Windows-1252 / Windows-1256 (سایت‌های قدیمی فارسی)**، ریدایرکت خودکار `<meta http-equiv="refresh">` و رفتار دقیق فرم‌ها (`<select>`، گروه رادیوها، `<fieldset disabled>` و `[inert]`).
- **موتور CSS3/4 و Layout هم‌تراز با Blink (بدون GPU):** Flexbox Level 1 (`row`/`column`/`wrap`/`order`/`flex`/`justify-content`/`align-items`/`gap`), CSS Grid (`px`/`%`/`fr`/`auto`/`repeat`/`span`), جریان افقی inline و wrapping، margin collapsing عمودی، `margin: 0 auto`، جداول هم‌ستون (`colspan`)، ترتیب رسم و hit-test با `z-index`، `transform: translate`، `calc()`/`min()`/`max()`/`clamp()`، `@media prefers-color-scheme`/height/orientation، اسکرین‌شات PNG/SVG با `border-radius`/`box-shadow`/`opacity` و خروجی PDF 1.4 با فونت `Courier` و شماره‌صفحه.
- **درخت دسترسی کرومیوم (`AXTree`) و شناسه‌های `@e1`:** خروجی استاندارد `Accessibility.getFullAXTree` همراه با `AccName 1.2` و `aria-describedby` برای کاهش ۹۰ درصدی مصرف توکن LLM.
- **هسته کامل وب‌پلتفرم روی QuickJS-NG ES2023+ (`nero-js`):** `LiveJsSession` زنده + ES Modules واقعی، **`IndexedDB`** ماندگار روی Origin، **`CacheStorage`**، **`WebSocket` واقعی** (SSRF-checked) و **`EventSource` (SSE)**، **WebCrypto مبتنی بر `ring`** (`SHA-1/256/384/512`, `HMAC`, `AES-128/256-GCM`)، `structuredClone` بازگشتی، `BroadcastChannel`، `TreeWalker`/`Range`/`PerformanceObserver`، رویدادهای `popstate`/`hashchange`، `::before`/`::after`، `grid-template-areas`، `@keyframes` و رفع جدول‌های تو در تو در Readability.
- **موتور Service Worker واقعی + `<iframe>`های تو در تو + رندر ارتقایافته (`v0.5.0`):** اجرای اسکریپت `navigator.serviceWorker.register('/sw.js')` با چرخه `install` → `activate` → رهگیری واقعی `fetch()` با `FetchEvent.respondWith()`، دریافت و پارس واقعی `<iframe>` (`src` و `srcdoc`) همراه با `contentDocument` / `contentWindow.postMessage()` / `window.frames`، پشتیبانی `<dialog>`/`<details><summary>`/`<template>.content`، به‌علاوه `<clipPath>` برای `overflow: hidden`، رسم `::before`/`::after`، پشتیبانی `dir="rtl"` و تشخیص خودکار متون فارسی/عربی، سایه دولایه و فریم `<img>`/`<iframe>` در SVG/PNG.
- **استک شبکه TLS 1.3 + HTTP/2 و پروفایل ماندگار (`nero-net`):** دیکودر `gzip`/`deflate`/`brotli`/`zstd`، کش **RFC 9111** (`Cache-Control: no-store|no-cache|max-age`, `ETag`/`If-None-Match`, `304 Not Modified`)، محاسبه `Sec-Fetch-Site`، کوکی‌جار **RFC 6265bis** (`__Secure-`/`__Host-`)، `multipart/form-data`، اشتراک `localStorage` روی یک Origin بین تب‌ها، ذخیره اتمی پروفایل با `--profile-dir` و `POST /v1/profile/save`، قوانین مسدودسازی/ماک و جست‌وجوی وب باز (`wikipedia`, `hn`, `arxiv`, `fleet`).

### 2. ابزارهای تخصصی ایجنت‌های هوش مصنوعی
- **مقاله‌خوان فوق‌سریع (`Readability`) + خواندن موازی دسته‌ای:** حذف خودکار منوها، سایدبارها، دکمه‌های ویرایش (`.mw-editsection`) و تبلیغات مستقیم از روی Arena DOM، استخراج عنوان دقیق، نویسنده، زمان مطالعه، تخمین توکن LLM، جداول GFM Markdown، لیست‌ها، بلوک‌های کد، نقل‌قول‌ها و پشتیبانی از `articleBody` در JSON-LD برای صفحات SPA.
- **مشاهده و جست‌وجوی کم‌مصرف تصاویر (Multimodal Vision):** کشف همه تصاویر صفحه بدون مصرف رم پیکسل و اولویت‌بندی خودکار تصاویر محتوایی قبل از آیکون‌های UI، خواندن ابعاد `PNG / JPEG / GIF / WebP / BMP / SVG` مستقیم از هدر باینری، جست‌وجو از طریق **Wikimedia Commons** (فیلتر دقیق `image/*` و مرتب‌سازی بر اساس ارتباط)، **NASA Open Images (`provider=nasa`)**، **Openverse** یا در کل تب‌های باز (`provider=fleet`) و ارسال بلوک بومی `type: "image"` در MCP تا مدل‌های Vision عکس را مستقیماً ببینند.
- **تشخیص غیرفعال دیوارهای کپچا (Human-in-the-Loop):** در صورت برخورد با چالش‌های انسانی (reCAPTCHA، hCaptcha، Turnstile، Altcha)، عملیات خودکار متوقف شده و وضعیت `human_handoff_required: true` گزارش می‌شود تا کاربر انسانی آن را تکمیل کند.
- **پل ترکیبی اختیاری کرومیوم (`--chromium-bridge`):** ۹۹.۵٪ تب‌ها با ~۱۰ کیلوبایت در Nero اجرا می‌شوند و در صورت نیاز به یک صفحه سنگین WebGL/Canvas، می‌توان همان یک تب را به یک ورکر Chromium واقعی Escalate کرد.

### 3. چهار رابط آماده برای هر نوع اکوسیستم
- **Chrome DevTools Protocol (CDP v1.3):** سازگار با Playwright، Puppeteer و ابزارهای CDP روی `/json/version` و `ws://.../devtools/browser`.
- **Native MCP Server (۲۴ ابزار):** هم روی `stdio` (`nero-browser mcp`) برای Claude/Cursor/Antigravity/Codex و هم روی HTTP (`POST /mcp`)، شامل `browser_search`، `browser_batch_act`، `browser_history` و `browser_network_rules`.
- **REST API + متریک‌های Prometheus (`/metrics`) + داشبورد زنده (`/`):** رصد لحظه‌ای رم، لایه‌های تب‌ها، تست استرس ۱٬۰۰۰ تب و بازرسی AXTree مستقیم از مرورگر.

---

## ⚡ شروع سریع (Quick Start)

### نصب و بیلد از سورس
```bash
git clone https://github.com/zarya8096-max/nero-browser.git
cd nero-browser
cargo build --release --bin nero-browser
```

### اجرای بنچمارک ۵٬۰۰۰ تب زیر ۱ گیگابایت رم
```bash
./target/release/nero-browser bench --tabs 5000
```

### اجرای سرور کامل (Dashboard + CDP v1.3 + REST API + HTTP MCP + Prometheus)
```bash
./target/release/nero-browser serve --host 127.0.0.1 --port 9222 --max-memory-mb 0 --max-live-js 48 --profile-dir ./nero-profile
```

### استفاده سریع از خط فرمان (CLI)
```bash
# خواندن سریع و تمیز یک مقاله به‌صورت Markdown
nero-browser read https://example.com

# استخراج المان‌های تعاملی (@e1, @e2, ...)
nero-browser fetch https://example.com --format interactive

# کشف و فیلتر تصاویر یک صفحه بدون مصرف رم پیکسل
nero-browser images https://example.com --query chart

# جست‌وجوی سریع عکس
nero-browser img-search "تخت جمشید" --limit 5

# جست‌وجوی سریع وب (ویکی‌پدیا فارسی/انگلیسی، هکرنیوز یا arXiv)
nero-browser search "تخت جمشید" --provider wikipedia --lang fa --limit 5

# اجرای جاوااسکریپت روی DOM صفحه
nero-browser eval https://example.com "document.title"
```

### اتصال به ایجنت‌های AI از طریق MCP
فایل کانفیگ آماده در [examples/mcp_config.json](examples/mcp_config.json):
```json
{
  "mcpServers": {
    "nero-browser": {
      "command": "nero-browser",
      "args": ["mcp", "--max-memory-mb", "0"]
    }
  }
}
```

---

## 📦 ساختار ۱۱ ماژول (Rust Workspace)

| ماژول | وظیفه |
|---|---|
| `nero-core` | اینترنر سراسری رشته‌ها، فشرده‌ساز Pure-Rust LZ4، مانیتور RSS و پروفایل‌های Chrome 134 |
| `nero-dom` | Flat Arena DOM، پارسر HTML5، دیکودر ۱۴۰+ Entity و اسنپ‌شات باینری |
| `nero-style` | پارسر و سلکتور CSS3/4، `calc()`/`min()`/`max()`/`clamp()`، `@media prefers-color-scheme`، کَش اشتراکی SHA-256 |
| `nero-layout` | Flexbox Level 1، CSS Grid، inline flow، جداول هم‌ستون، `z-index` و رندرر PNG/SVG + PDF 1.4 |
| `nero-ax` | درخت دسترسی کرومیوم AXTree، AccName 1.2، مقاله‌خوان Readability و تشخیص‌گر Gate |
| `nero-js` | نشست‌های زنده QuickJS-NG ES2023+، ES Modules، WebCrypto، Observerها و سندباکس |
| `nero-net` | کلاینت async TLS 1.3 + HTTP/2، کش RFC 9111 (`ETag`/`304`)، کوکی RFC 6265bis، `ProfileStore` و کَش ۶۴MB تصاویر |
| `nero-fleet` | مدیریت هزاران تب سه‌لایه (Hot/Warm/Frozen)، `localStorage` مشترک روی Origin، LRU `LiveJsSession` و پل Chromium |
| `nero-cdp` | سرور Chrome DevTools Protocol v1.3 در **۱۷ دامنه** (سازگار با Playwright/Puppeteer) |
| `nero-mcp` | سرور بومی Model Context Protocol با **۲۹ ابزار** و پشتیبانی Vision |
| `nero-cli` | باینری `nero-browser`، REST API، داشبورد زنده و بنچمارکر |

> **محدودیت‌های آگاهانه:** Nero Browser یک موتور Headless در Rust برای اتوماسیون و مقیاس هزاران تب است و در حال حاضر شامل رندر فونت وب/RTL با Skia/HarfBuzz، WebGL/WebGPU، WebRTC، Service Worker، IndexedDB، پخش ویدئوی HTML5 یا دور زدن کپچا نیست (برای صفحات نادر GPU/WebGL از `--chromium-bridge` استفاده کنید).

---

## 📄 لایسنس

متن‌باز تحت لایسنس **MIT** — جزئیات در [LICENSE](LICENSE).

</div>
