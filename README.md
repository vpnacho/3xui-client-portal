# 3x-ui Client Portal

[![CI / Build & Test](https://github.com/vpnacho/3xui-client-portal/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/vpnacho/3xui-client-portal/actions/workflows/ci.yml)

Read-only subscription portal for a [3x-ui (MHSanaei)](https://github.com/MHSanaei/3x-ui) panel.
The backend is Rust (`axum`/`reqwest`/`tokio`) and uses the authenticated Panel API only.
It never fetches the 3x-ui Subscription Service or any public subscription URL.

- `server-rs/` - Rust API server, panel client, privacy-safe IP aggregation.
- `server/` - legacy Node implementation retained during migration; not used by the Docker image.
- `client/` - React + Vite + Tailwind subscription page (RTL, Persian UI).

## Endpoints

| Route | Purpose |
| --- | --- |
| `GET /{SUB_PATH}/:token` | Browser gets the SPA; other clients get Panel API configs, base64 encoded, with usage/profile headers. |
| `GET /api/client/:token` | JSON for the subscription page (`404` when the token is unknown): usage, expiry, every config, live online state and per-country connection counts. |
| `GET /api/public-config` | Appearance settings only (title, announcement, footer, home lookup, refresh interval). No panel data. |
| `GET /api/health`, `GET /health` | Liveness probes. |

### Privacy invariants

- Raw client IPs never leave the server. `/api/client/:token` exposes only
  `{ connections, countries: [{ code, name, count }] }`.
- The response contains only `email, enable, upload, download, total,
  expiryTime, subscriptionUrl, vlessUri, configs, online, connections,
  countries` — never another client, never panel internals.
- Subscription lookups match exact `subId` only; email lookups are rejected.

### Abuse protection

The token routes share an in-memory IP limiter: 12 requests/minute by default;
after more than 5 consecutive 4xx responses the IP is blocked for 15 minutes.
`TRUST_PROXY` defaults to one trusted proxy hop (forwarded client address).

## Configuration

Copy the example file and fill in the panel details:

```bash
cp .env.example .env
```

| Variable | Description |
| --- | --- |
| `PORT` | Listener/healthcheck port (defaults to `3000`). |
| `SUB_PATH` | Public subscription path segment (defaults to `sub`). |
| `PUBLIC_SUB_URL` | Optional fixed display URL origin; otherwise derives from trusted proxy headers and `Host`. Never fetched. |
| `PANEL_URL` | Full panel base URL **including** the secret path, e.g. `https://panel.example.com:2053/secretpath`. |
| `PANEL_USERNAME`, `PANEL_PASSWORD` | Panel login. |
| `PANEL_TIMEOUT_MS` | Panel request timeout, default `20000`. |
| `PANEL_INSECURE_TLS` | Allow invalid panel certificates only when explicitly true. |
| `NODE_TLS_REJECT_UNAUTHORIZED=0` | Compatibility opt-in for invalid panel certificates. |
| `CACHE_TTL_SECONDS` | In-memory client-list TTL, default `15`. |
| `GEOIP_DB` | Optional path to a MaxMind GeoLite2 Country database. |
| `TRUST_PROXY` | Trust forwarded client IP headers for rate limiting (default enabled/one proxy). |
| `RATE_LIMIT_WINDOW_MS`, `RATE_LIMIT_MAX_REQUESTS` | Public token request window and cap. |
| `RATE_LIMIT_FAILURE_THRESHOLD`, `RATE_LIMIT_BLOCK_MS` | Consecutive failure threshold and block duration. |
| `APP_TITLE` | Page title (browser tab and header). |
| `ANNOUNCEMENT_ENABLED` | Show the announcement card (`true`/`false`). |
| `ANNOUNCEMENT_TITLE`, `ANNOUNCEMENT_TEXT` | Announcement copy. |
| `FOOTER_AUTHOR_NAME`, `FOOTER_AUTHOR_URL` | Footer credit and its link. |
| `ENABLE_HOME_LOOKUP` | Show the subscription lookup form on `/`. |
| `PROFILE_UPDATE_INTERVAL` | `Profile-Update-Interval` header in hours (`1`-`720`). |

The Rust server reads environment variables and a local `.env` fallback.

### Connection details come from the panel

Links are built straight from the panel: `externalProxy` (address, port, SNI)
when the inbound defines one, otherwise the inbound `listen`/`port`. There is no
host override any more, so the address shown in the panel is the address clients
receive. If the panel listens on `0.0.0.0`/`127.0.0.1`, set a public
`externalProxy` (or the `listen` address) in the panel itself.

Sizes are taken as the panel reports them: `stats.total` is already **bytes**,
so a 5 GB plan renders as `5 GB`.

## Run with Docker Compose

`.env` must exist next to `docker-compose.yml` before the first start, because
`env_file` is read by Compose itself:

```bash
cp .env.example .env   # then edit the panel URL and credentials
```

```bash
# Build and start in the background
docker compose up -d --build

# Follow logs
docker compose logs -f xui-portal

# Update after pulling changes: rebuild and recreate the container
docker compose up -d --build --force-recreate

# Stop the service
docker compose down
```

The build needs the internet once (npm registry). Put the whole project
directory on the server; `client/dist` is produced inside the image, so it does
not need to be committed or copied.

## Run without Docker

```bash
# Build the existing frontend
cd client && npm ci && npm run build

# Backend
cd ../server-rs && cargo run --release
```

Run backend tests with `cd server-rs && cargo test`. For country names/counts,
mount a MaxMind GeoLite2 Country database and set `GEOIP_DB`; without it, valid
addresses are counted under `XX`. Raw IPs are never serialized.

Migration note for `nacho-nu`: remove any `XUI_SUB_URL` configuration and the
old Subscription-service port exposure/host mapping. `PUBLIC_SUB_URL` is an
optional string-generation override, not a network destination. The built-in
`--healthcheck` probes `/health` locally.
