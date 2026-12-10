# Repository Guidelines

This repository contains a Rust backend and a React/Vite frontend for a read-only
3x-ui (MHSanaei) subscription portal. The backend communicates only with the
3x-ui Panel API; it does not fetch from the 3x-ui Subscription Service.

## Project Structure

- `server-rs/` — Rust/Axum backend, panel API client, tests, and Cargo files.
- `client/` — React/Vite frontend. Avoid changing it unless the task requires it.
- `.github/workflows/ci.yml` — frontend build and Rust formatting/test/release checks.
- Root — `Dockerfile`, `docker-compose.yml`, `.env.example`, and `README.md`.

## Build and Test

```powershell
Push-Location client
npm ci
npm run build
Pop-Location

Push-Location server-rs
cargo fmt --check
cargo test --locked
cargo build --release --locked
Pop-Location

docker compose up -d --build
```

The Docker build compiles the frontend and backend in separate stages. The Rust
server serves the generated `client/dist` SPA.

## Conventions and Security

- Keep frontend changes isolated to `client/` and preserve its existing API contract.
- Never log credentials, API tokens, cookies, CSRF values, raw client IPs, or full
  panel client records.
- Never fetch a subscription URL or make a request to the 3x-ui Subscription Service.
- Keep secrets in an untracked `.env`; document supported settings in `.env.example`.
- Preserve the exact `subId`-only lookup rule and never expose raw IP addresses.
