# 3x-ui Client Portal

**A privacy-minded, read-only subscription portal for 3x-ui v3.12.0.**

[![Build & test](https://github.com/vpnacho/3xui-client-portal/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/vpnacho/3xui-client-portal/actions/workflows/ci.yml)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/backend-Rust-orange?logo=rust)
![React + Vite](https://img.shields.io/badge/frontend-React%20%2B%20Vite-646CFF?logo=vite)
![Docker](https://img.shields.io/badge/deploy-Docker-2496ED?logo=docker)

**Languages:** [English](#english) | [فارسی](#فارسی)

<a id="english"></a>
## English

### Overview

3x-ui Client Portal provides a Persian/RTL-friendly web page and subscription
endpoint for clients managed by a [3x-ui (MHSanaei)](https://github.com/MHSanaei/3x-ui)
panel. The Rust backend uses the **3x-ui v3.12.0 Panel API only**. It does not
contact the Subscription Service, port `2087`, or any public subscription URL.

### Features

- **Domain-agnostic URLs:** builds the displayed subscription URL from
  `X-Forwarded-Proto` and `X-Forwarded-Host` (falling back to `Host`). An optional
  `PUBLIC_SUB_URL` can override the derived origin. The URL is display/copy data,
  never a network destination.
- **Panel API authentication:** supports static `PANEL_API_TOKEN` Bearer auth;
  username/password login with cookie and CSRF rotation is the fallback.
- **Private client lookup:** exact `subId` matching only. Panel email addresses
  are never accepted as lookup keys.
- **Dual-mode subscription route:** `/{SUB_PATH}/{subId}` serves the SPA to
  browsers requesting HTML. Other clients receive Base64-encoded Panel API
  configuration links with `Subscription-Userinfo` and profile headers.
- **Privacy-safe connections:** obtains client IP history from the Panel API,
  deduplicates addresses, and computes country counts locally with MaxMind GeoIP.
  Raw IP addresses are never included in an API response.
- **Abuse protection:** in-memory IP rate limiting, trusted reverse-proxy address
  extraction, security headers, and structured runtime logs.
- **Customizable portal:** Persian RTL UI, announcement banner, title, and footer.

### Tech stack

| Layer | Technologies |
| --- | --- |
| Backend | Rust, Axum, Tokio, Reqwest, Serde, MaxMindDB |
| Frontend | React, Vite |
| Deployment | Multi-stage Docker build, Docker Compose |

### Quick start with Docker Compose

1. Copy the example configuration and edit it:

   ```sh
   cp .env.example .env
   ```

   On PowerShell:

   ```powershell
   Copy-Item .env.example .env
   ```

2. Set `PANEL_URL` to the full panel base URL, including any panel URL prefix.
   Prefer a static API token:

   ```dotenv
   PANEL_URL=https://panel.example.com:2053/your-panel-prefix
   PANEL_API_TOKEN=replace-with-your-3x-ui-api-token
   SUB_PATH=sub
   TRUST_PROXY=1
   ```

   With `PANEL_API_TOKEN` set, `PANEL_USERNAME` and `PANEL_PASSWORD` are not
   needed. To use the session fallback instead, leave `PANEL_API_TOKEN` empty and
   provide both username and password. Never commit `.env`.

3. Start the portal:

   ```sh
   docker compose up -d --build
   docker compose logs -f xui-portal
   ```

   The portal listens on port `3000` inside the container. `PORT` in `.env`
   controls the host-side published port in the supplied Compose file.

#### Optional country database

Without a MaxMind GeoLite2 Country database, connections are counted under the
unknown (`XX`) country code. To enable country names/codes, obtain a
`GeoLite2-Country.mmdb` database and mount it read-only. Add the following under
the `xui-portal` service in `docker-compose.yml`:

```yaml
    environment:
      PORT: "3000"
      GEOIP_DB: /app/GeoLite2-Country.mmdb
    volumes:
      - ./GeoLite2-Country.mmdb:/app/GeoLite2-Country.mmdb:ro
```

Keep any existing service environment entries when adding these lines.

### Reverse proxy setup

For NPMplus, Nginx, or another trusted reverse proxy, forward the original
request host and scheme so generated URLs use the public domain. For Nginx, the
relevant proxy headers are:

```nginx
proxy_set_header Host              $host;
proxy_set_header X-Forwarded-Host  $host;
proxy_set_header X-Forwarded-Proto $scheme;
proxy_set_header X-Forwarded-For   $proxy_add_x_forwarded_for;
```

Keep `TRUST_PROXY=1` only when requests reach the app through a proxy you control.
Do not expose the backend directly to untrusted networks while trusting spoofable
forwarded headers. The application uses the rightmost valid X-Forwarded-For hop
or `CF-Connecting-IP` for rate-limit buckets.

### Routes

| Route | Behavior |
| --- | --- |
| `GET /{SUB_PATH}/{subId}` | Browser: SPA HTML. Subscription client: Base64 links and profile/usage headers. |
| `GET /api/client/{subId}` | Client usage, expiry, online state, configs, and country aggregates. |
| `GET /api/public-config` | Public UI settings; contains no panel client records. |
| `GET /health` and `GET /api/health` | Health checks. |

Lookups are exact `subId` matches; submitting a panel email returns `404`.
Subscription configurations are fetched from the Panel API
`/panel/api/clients/subLinks/{subId}`. There are no outbound subscription URL
requests.

### Local development and verification

Build the frontend:

```sh
cd client
npm ci
npm run build
```

Check and test the Rust backend:

```sh
cd server-rs
cargo fmt --check
cargo test --locked
cargo build --release --locked
```

Run the app with `cargo run --release` from `server-rs/` after building the
frontend. The server serves `client/dist`; configure `CLIENT_DIST` if the build
directory is elsewhere.

### Security, privacy, and licensing

- Use HTTPS for the portal and panel. Keep panel tokens/passwords in a secret
  manager or untracked `.env`.
- `PANEL_INSECURE_TLS=true` disables panel certificate verification; use it only
  for a deliberate private/self-signed certificate setup.
- Client lookups use `subId` only. Raw IP addresses are processed in memory for
  deduplication and country aggregation, and are not serialized into responses.
- The project is licensed under **GNU AGPL-3.0**. Preserve the `VPNacho` and
  project copyright/license notices when redistributing. If you modify the
  program and make it available for network use, AGPL-3.0 requires users to be
  offered the corresponding source code under the license terms. Do not remove
  or misrepresent the upstream attribution.
- Redistributing without preserving the required source attribution, or
  providing a modified network service without its corresponding source offer,
  violates the applicable AGPL-3.0 conditions.

Copyright (C) 2026 VPNacho. See [LICENSE](LICENSE).

<a id="فارسی"></a>
<div dir="rtl" align="right">

## فارسی

### معرفی

پرتال **3x-ui Client Portal** یک صفحهٔ اشتراک فارسی و راست‌چین برای کاربران پنل
3x-ui نسخهٔ 3.12.0 است. بک‌اند با Rust نوشته شده و فقط از **Panel API** استفاده
می‌کند؛ هیچ درخواستی به سرویس Subscription، پورت `2087` یا آدرس عمومی اشتراک
ارسال نمی‌شود.

### امکانات

- **آدرس مستقل از دامنه:** آدرس نمایشی اشتراک از هدرهای
  `X-Forwarded-Proto` و `X-Forwarded-Host` و در صورت نبود آن‌ها از `Host` ساخته
  می‌شود. متغیر اختیاری `PUBLIC_SUB_URL` می‌تواند مبدأ را جایگزین کند. این آدرس
  فقط برای نمایش، کپی و QR است و هرگز مقصد درخواست شبکه نیست.
- **احراز هویت پنل:** پشتیبانی از توکن ثابت `PANEL_API_TOKEN` با Bearer؛ در صورت
  خالی بودن آن، ورود با نام کاربری/گذرواژه و نشست کوکی/CSRF استفاده می‌شود.
- **جست‌وجوی امن:** جست‌وجو فقط با تطبیق دقیق `subId` انجام می‌شود و ایمیل پنل
  به‌عنوان کلید جست‌وجو پذیرفته نیست.
- **مسیر دوحالتهٔ اشتراک:** مسیر `/{SUB_PATH}/{subId}` برای مرورگر HTML و SPA را
  نمایش می‌دهد؛ کلاینت‌های VPN لینک‌های پنل را به‌شکل Base64 همراه با هدرهای
  `Subscription-Userinfo` و اطلاعات پروفایل دریافت می‌کنند.
- **حریم خصوصی اتصال‌ها:** تاریخچهٔ IP از Panel API گرفته و به‌صورت محلی
  یکتا‌سازی و با MaxMind GeoIP دسته‌بندی می‌شود. آدرس خام IP در هیچ پاسخ API
  منتشر نمی‌شود.
- **محافظت در برابر سوءاستفاده:** محدودیت نرخ درخواست، پشتیبانی از IP پراکسی
  مورداعتماد، هدرهای امنیتی و گزارش‌های اجرایی ساخت‌یافته.
- **رابط فارسی:** طراحی راست‌چین و امکان تنظیم عنوان، بنر اطلاعیه و اطلاعات پایین
  صفحه.

### فناوری‌ها

| بخش | فناوری |
| --- | --- |
| بک‌اند | Rust، Axum، Tokio، Reqwest، Serde، MaxMindDB |
| فرانت‌اند | React، Vite |
| استقرار | ساخت چندمرحله‌ای Docker و Docker Compose |

### شروع سریع با Docker Compose

۱. فایل نمونه را کپی و تنظیم کنید:

</div>

```sh
cp .env.example .env
```

<div dir="rtl" align="right">

در PowerShell:

</div>

```powershell
Copy-Item .env.example .env
```

<div dir="rtl" align="right">

۲. آدرس کامل پنل را در `PANEL_URL` قرار دهید. استفاده از توکن ثابت پیشنهاد
می‌شود:

</div>

```dotenv
PANEL_URL=https://panel.example.com:2053/your-panel-prefix
PANEL_API_TOKEN=توکن-واقعی-پنل
SUB_PATH=sub
TRUST_PROXY=1
```

<div dir="rtl" align="right">

با تنظیم `PANEL_API_TOKEN` نیازی به `PANEL_USERNAME` و `PANEL_PASSWORD` نیست.
برای روش ورود نشست‌محور، توکن را خالی بگذارید و نام کاربری و گذرواژه را تنظیم
کنید. فایل `.env` را در مخزن منتشر نکنید.

۳. سرویس را اجرا و گزارش‌ها را مشاهده کنید:

</div>

```sh
docker compose up -d --build
docker compose logs -f xui-portal
```

<div dir="rtl" align="right">

پورت داخل کانتینر `3000` است. در Compose فعلی مقدار `PORT` پورت سمت میزبان را
تنظیم می‌کند.

#### پایگاه دادهٔ اختیاری کشورها

بدون دیتابیس MaxMind GeoLite2 Country، اتصال‌ها با کد کشور ناشناخته (`XX`)
محاسبه می‌شوند. برای فعال‌کردن کشورها، فایل مجاز
`GeoLite2-Country.mmdb` را تهیه و به‌شکل فقط‌خواندنی mount کنید. این بخش را زیر
سرویس `xui-portal` در `docker-compose.yml` اضافه کنید:

</div>

```yaml
    environment:
      PORT: "3000"
      GEOIP_DB: /app/GeoLite2-Country.mmdb
    volumes:
      - ./GeoLite2-Country.mmdb:/app/GeoLite2-Country.mmdb:ro
```

<div dir="rtl" align="right">

هنگام افزودن این تنظیمات، ورودی‌های موجود سرویس را حفظ کنید.

### تنظیم پراکسی معکوس

در NPMplus، Nginx یا پراکسی مورداعتماد دیگر، دامنه و پروتکل اصلی را به برنامه
منتقل کنید تا آدرس اشتراک با دامنهٔ عمومی ساخته شود. نمونهٔ تنظیم Nginx:

</div>

```nginx
proxy_set_header Host              $host;
proxy_set_header X-Forwarded-Host  $host;
proxy_set_header X-Forwarded-Proto $scheme;
proxy_set_header X-Forwarded-For   $proxy_add_x_forwarded_for;
```

<div dir="rtl" align="right">

`TRUST_PROXY=1` را فقط زمانی فعال کنید که درخواست‌ها از پراکسی تحت کنترل شما
عبور می‌کنند. اگر هدرهای ارسالی کاربر قابل جعل باشند، برنامه را مستقیم در
دسترس شبکهٔ غیرقابل‌اعتماد قرار ندهید. برای محدودیت نرخ، آخرین IP معتبر در
`X-Forwarded-For` یا هدر `CF-Connecting-IP` استفاده می‌شود.

### مسیرها

| مسیر | عملکرد |
| --- | --- |
| `GET /{SUB_PATH}/{subId}` | مرورگر: SPA؛ کلاینت اشتراک: لینک‌های Base64 و هدرهای مصرف/پروفایل |
| `GET /api/client/{subId}` | مصرف، انقضا، وضعیت آنلاین، تنظیمات و آمار کشور |
| `GET /api/public-config` | تنظیمات عمومی رابط، بدون اطلاعات کاربران پنل |
| `GET /health` و `GET /api/health` | بررسی سلامت سرویس |

شناسه فقط با `subId` دقیق تطبیق داده می‌شود و جست‌وجو با ایمیل پنل پاسخ `404`
می‌دهد. تنظیمات اتصال از مسیر
`/panel/api/clients/subLinks/{subId}` در Panel API دریافت می‌شوند؛ هیچ درخواست
خارجی به URL اشتراک انجام نمی‌شود.

### توسعه و آزمون محلی

ساخت فرانت‌اند:

</div>

```sh
cd client
npm ci
npm run build
```

<div dir="rtl" align="right">

بررسی و آزمون بک‌اند Rust:

</div>

```sh
cd server-rs
cargo fmt --check
cargo test --locked
cargo build --release --locked
```

<div dir="rtl" align="right">

پس از ساخت فرانت‌اند، از پوشهٔ `server-rs/` دستور `cargo run --release` را
اجرا کنید. سرور فایل‌های `client/dist` را ارائه می‌دهد؛ در صورت نیاز مسیر
`CLIENT_DIST` را تغییر دهید.

### امنیت، حریم خصوصی و مجوز

- برای پرتال و پنل از HTTPS استفاده کنید و توکن/گذرواژه را در secret manager یا
  فایل محلیِ ثبت‌نشدهٔ `.env` نگه دارید.
- `PANEL_INSECURE_TLS=true` اعتبارسنجی گواهی پنل را غیرفعال می‌کند؛ فقط برای
  گواهی خصوصی یا self-signed و با آگاهی از ریسک استفاده شود.
- جست‌وجو فقط با `subId` انجام می‌شود. IP خام فقط در حافظه برای یکتا‌سازی و
  تجمیع کشور پردازش شده و در پاسخ‌ها قرار نمی‌گیرد.
- این پروژه تحت مجوز **GNU AGPL-3.0** منتشر شده است. هنگام بازنشر، اعلان‌های
  حق‌نشر و مجوز مربوط به `VPNacho` و پروژه را حفظ کنید. اگر نسخهٔ تغییر‌یافته را
  از طریق شبکه در اختیار کاربران می‌گذارید، طبق شرایط AGPL-3.0 باید کد منبع
  متناظر را نیز در دسترس آنان قرار دهید. انتساب منبع را حذف یا نادرست معرفی
  نکنید.
- بازنشر بدون حفظ انتساب لازم به منبع، یا ارائهٔ نسخهٔ تغییر‌یافته از طریق شبکه
  بدون فراهم‌کردن کد منبع متناظر، شرایط مجوز AGPL-3.0 را نقض می‌کند.

حق‌نشر © ۲۰۲۶ VPNacho. متن کامل در فایل [LICENSE](LICENSE) قرار دارد.

</div>
