use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use regex::Regex;
use reqwest::{Client, Method};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    env,
    hash::{Hash, Hasher},
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use tower_http::{compression::CompressionLayer, services::ServeDir, trace::TraceLayer};
use url::Url;

#[derive(Clone)]
struct AppState {
    panel: Arc<Panel>,
    public: PublicConfig,
    sub_path: String,
    public_sub_url: String,
    client_dist: String,
    limiter: RateLimiter,
}

#[derive(Clone)]
struct RateLimiter {
    entries: Arc<Mutex<HashMap<String, RateEntry>>>,
    window: Duration,
    maximum: usize,
    failure_threshold: usize,
    block: Duration,
    trust_proxy: bool,
}
#[derive(Default)]
struct RateEntry {
    hits: VecDeque<Instant>,
    failures: usize,
    blocked_until: Option<Instant>,
}

impl RateLimiter {
    fn from_env() -> Self {
        let duration = |key: &str, fallback: u64| {
            env::var(key)
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(fallback)
        };
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            window: Duration::from_millis(duration("RATE_LIMIT_WINDOW_MS", 60_000)),
            maximum: duration("RATE_LIMIT_MAX_REQUESTS", 12) as usize,
            failure_threshold: duration("RATE_LIMIT_FAILURE_THRESHOLD", 5) as usize,
            block: Duration::from_millis(duration("RATE_LIMIT_BLOCK_MS", 900_000)),
            trust_proxy: env::var("TRUST_PROXY")
                .map(|v| {
                    !matches!(
                        v.to_ascii_lowercase().as_str(),
                        "false" | "0" | "no" | "off"
                    )
                })
                .unwrap_or(true),
        }
    }

    async fn check(&self, ip: &str) -> Result<(), u64> {
        let now = Instant::now();
        let mut entries = self.entries.lock().await;
        let entry = entries.entry(ip.to_string()).or_default();
        if let Some(until) = entry.blocked_until {
            if until > now {
                return Err(until.duration_since(now).as_secs().max(1));
            }
            entry.blocked_until = None;
            entry.failures = 0;
            entry.hits.clear();
        }
        while entry
            .hits
            .front()
            .is_some_and(|at| now.duration_since(*at) >= self.window)
        {
            entry.hits.pop_front();
        }
        if entry.hits.len() >= self.maximum {
            return Err(self
                .window
                .saturating_sub(now.duration_since(*entry.hits.front().unwrap()))
                .as_secs()
                .max(1));
        }
        entry.hits.push_back(now);
        Ok(())
    }

    async fn record(&self, ip: &str, status: StatusCode) {
        let mut entries = self.entries.lock().await;
        let Some(entry) = entries.get_mut(ip) else {
            return;
        };
        if status == StatusCode::TOO_MANY_REQUESTS {
            return;
        }
        if status.is_success() {
            entry.failures = 0;
            return;
        }
        if status.is_client_error() {
            entry.failures += 1;
            if entry.failures > self.failure_threshold {
                entry.blocked_until = Some(Instant::now() + self.block);
                entry.failures = 0;
                entry.hits.clear();
            }
        }
    }
}

#[derive(Clone, Serialize)]
struct PublicConfig {
    #[serde(rename = "appTitle")]
    app_title: String,
    announcement: Announcement,
    footer: Footer,
    #[serde(rename = "enableHomeLookup")]
    enable_home_lookup: bool,
    #[serde(rename = "profileUpdateInterval")]
    profile_update_interval: u64,
    #[serde(rename = "subPath")]
    sub_path: String,
}
#[derive(Clone, Serialize)]
struct Announcement {
    enabled: bool,
    title: String,
    text: String,
}
#[derive(Clone, Serialize)]
struct Footer {
    #[serde(rename = "authorName")]
    author_name: String,
    #[serde(rename = "authorUrl")]
    author_url: String,
}

struct Panel {
    base: String,
    origin: String,
    username: String,
    password: String,
    api_token: String,
    client: Client,
    auth: Mutex<Auth>,
    cache: Mutex<Option<(Instant, Vec<Value>, Vec<String>, usize)>>,
    cache_ttl: Duration,
}
#[derive(Default)]
struct Auth {
    csrf: String,
    logged_in: bool,
}

#[derive(Serialize, Clone)]
struct Config {
    remark: String,
    protocol: String,
    network: String,
    security: String,
    uri: String,
}
#[derive(Clone)]
struct ClientInfo {
    email: String,
    enable: bool,
    upload: u64,
    download: u64,
    total: u64,
    expiry: i64,
    uris: Vec<String>,
    configs: Vec<Config>,
    online: bool,
    connections: usize,
    countries: Vec<Country>,
}
#[derive(Serialize, Clone)]
struct Country {
    code: String,
    name: String,
    count: usize,
}

fn env_string(key: &str, fallback: &str) -> String {
    env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| fallback.into())
}
fn env_bool(key: &str, fallback: bool) -> bool {
    env::var(key)
        .ok()
        .map(|v| matches!(v.to_lowercase().as_str(), "true" | "1" | "yes" | "on"))
        .unwrap_or(fallback)
}
fn truth(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0)
}
fn number(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| v.as_i64().map(|n| n.max(0) as u64))
        .unwrap_or(0)
}
fn token_ok(s: &str) -> bool {
    s.len() >= 6
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn obj(v: &Value) -> &Value {
    v.get("obj").unwrap_or(&Value::Null)
}
fn uri_config(uri: &str) -> Option<Config> {
    let (scheme, rest) = uri.trim().split_once("://")?;
    let protocol = scheme.to_ascii_uppercase();
    let remark = uri
        .split_once('#')
        .map(|x| percent_decode(x.1))
        .unwrap_or_default();
    let parsed = Url::parse(uri).ok();
    let query = parsed
        .as_ref()
        .map(|u| u.query_pairs().collect::<HashMap<_, _>>())
        .unwrap_or_default();
    let network = query
        .get("type")
        .or(query.get("network"))
        .map(|v| v.to_string())
        .unwrap_or_else(|| "tcp".into());
    let security = query
        .get("security")
        .map(|v| v.to_string())
        .unwrap_or_else(|| "none".into());
    let _ = rest;
    Some(Config {
        remark,
        protocol,
        network,
        security,
        uri: uri.trim().to_string(),
    })
}
fn percent_decode(s: &str) -> String {
    s.replace("%20", " ")
        .replace("%40", "@")
        .replace("%3A", ":")
}

impl Panel {
    fn new() -> Arc<Self> {
        let base = env_string("PANEL_URL", "")
            .trim_end_matches('/')
            .to_string();
        let origin = Url::parse(&base)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        let insecure = env_bool("PANEL_INSECURE_TLS", false)
            || env::var("NODE_TLS_REJECT_UNAUTHORIZED").ok().as_deref() == Some("0");
        let timeout = env_string("PANEL_TIMEOUT_MS", "20000")
            .parse::<u64>()
            .unwrap_or(20_000);
        let client = Client::builder()
            .cookie_store(true)
            .timeout(Duration::from_millis(timeout))
            .redirect(reqwest::redirect::Policy::none())
            .pool_idle_timeout(Duration::from_secs(30))
            .tcp_keepalive(Duration::from_secs(30))
            .danger_accept_invalid_certs(insecure)
            .build()
            .expect("reqwest client");
        Arc::new(Self {
            base,
            origin,
            username: env_string("PANEL_USERNAME", ""),
            password: env_string("PANEL_PASSWORD", ""),
            api_token: env_string("PANEL_API_TOKEN", "").trim().to_string(),
            client,
            auth: Mutex::new(Auth::default()),
            cache: Mutex::new(None),
            cache_ttl: Duration::from_secs(
                env_string("CACHE_TTL_SECONDS", "15").parse().unwrap_or(15),
            ),
        })
    }

    async fn login_locked(&self, auth: &mut Auth) -> Result<(), String> {
        if self.base.is_empty() || self.username.is_empty() || self.password.is_empty() {
            return Err("panel credentials missing".into());
        }
        let response = self
            .client
            .get(format!("{}/", self.base))
            .send()
            .await
            .map_err(|_| "panel login page unavailable".to_string())?;
        if !response.status().is_success() {
            return Err(format!("panel login page HTTP {}", response.status()));
        }
        let html = response
            .text()
            .await
            .map_err(|_| "panel login page unreadable".to_string())?;
        let csrf = csrf_from_html(&html).unwrap_or_default();
        let form = [
            ("username", self.username.as_str()),
            ("password", self.password.as_str()),
        ];
        let response = self
            .client
            .post(format!("{}/login", self.base))
            .form(&form)
            .header(header::ORIGIN, &self.origin)
            .header(header::REFERER, format!("{}/", self.base))
            .header("X-Requested-With", "XMLHttpRequest")
            .header("X-CSRF-Token", &csrf)
            .send()
            .await
            .map_err(|_| "panel login failed".to_string())?;
        if !response.status().is_success() {
            return Err(format!("panel login HTTP {}", response.status()));
        }
        let page = self
            .client
            .get(format!("{}/panel/clients", self.base))
            .send()
            .await
            .map_err(|_| "panel csrf refresh failed".to_string())?;
        let html = page.text().await.unwrap_or_default();
        auth.csrf = csrf_from_html(&html)
            .filter(|s| !s.is_empty())
            .unwrap_or(csrf);
        auth.logged_in = true;
        Ok(())
    }

    async fn request(&self, method: Method, path: &str, form: bool) -> Result<Value, String> {
        if !self.api_token.is_empty() {
            return self.request_with_api_token(method, path, form).await;
        }
        let mut auth = self.auth.lock().await;
        if !auth.logged_in {
            self.login_locked(&mut auth).await?;
        }
        let mut auth_retry = false;
        let mut transient_retry = false;
        loop {
            let url = format!("{}{}", self.base, path);
            let mut req = self
                .client
                .request(method.clone(), &url)
                .header(header::ACCEPT, "application/json");
            if method == Method::POST {
                req = req
                    .header(header::ORIGIN, &self.origin)
                    .header(header::REFERER, format!("{}/panel/clients", self.base))
                    .header("X-Requested-With", "XMLHttpRequest")
                    .header(
                        header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded; charset=UTF-8",
                    )
                    .header("x-csrf-token", &auth.csrf);
                if form {
                    req = req.form(&[("page", "1")]);
                } else {
                    req = req.body("");
                }
            }
            match req.send().await {
                Ok(response) => {
                    let status = response.status();
                    let location = response
                        .headers()
                        .get(header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let content_type = response
                        .headers()
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let location_path = Url::parse(&location)
                        .map(|url| url.path().to_string())
                        .unwrap_or_else(|_| location.split('?').next().unwrap_or("").to_string());
                    let panel_path = Url::parse(&self.base)
                        .map(|url| url.path().trim_end_matches('/').to_string())
                        .unwrap_or_default();
                    let redirected_to_login =
                        matches!(status, StatusCode::FOUND | StatusCode::SEE_OTHER)
                            && (location_path.ends_with("/login")
                                || location_path == "/"
                                || (!panel_path.is_empty()
                                    && location_path.trim_end_matches('/') == panel_path));
                    let auth_status =
                        matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN);
                    if auth_status || redirected_to_login {
                        log_panel_failure(path, &format!("http_{}", status.as_u16()), "relogin");
                        if auth_retry {
                            log_panel_failure(path, "session_rejected", "none");
                            return Err("panel authorization rejected after refresh".into());
                        }
                        auth.csrf.clear();
                        auth.logged_in = false;
                        self.login_locked(&mut auth).await?;
                        auth_retry = true;
                        continue;
                    }
                    if status.is_server_error() {
                        log_panel_failure(
                            path,
                            &format!("http_{}", status.as_u16()),
                            if transient_retry {
                                "exhausted"
                            } else {
                                "retry"
                            },
                        );
                        if transient_retry {
                            return Err(format!("panel HTTP {}", status));
                        }
                        transient_retry = true;
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        continue;
                    }
                    if !status.is_success() {
                        log_panel_failure(path, &format!("http_{}", status.as_u16()), "none");
                        return Err(format!("panel HTTP {}", status));
                    }

                    // The panel API should always return JSON. A login page can
                    // be served as HTTP 200 after a session expires, especially
                    // through Cloudflare/reverse proxies.
                    let body = match response.bytes().await {
                        Ok(body) => body,
                        Err(_) if !transient_retry => {
                            log_panel_failure(path, "response_decode", "relogin_retry");
                            transient_retry = true;
                            auth.csrf.clear();
                            auth.logged_in = false;
                            self.login_locked(&mut auth).await?;
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            continue;
                        }
                        Err(_) => {
                            log_panel_failure(path, "response_decode", "exhausted");
                            return Err("panel response decode error".into());
                        }
                    };
                    let json_content_type =
                        content_type.contains("application/json") || content_type.contains("+json");
                    let parsed = if json_content_type {
                        serde_json::from_slice::<Value>(&body).ok()
                    } else {
                        None
                    };
                    let payload = match parsed {
                        Some(value) => value,
                        None => {
                            log_panel_failure(
                                path,
                                "non_json_response",
                                if auth_retry {
                                    "exhausted"
                                } else {
                                    "relogin_retry"
                                },
                            );
                            if auth_retry {
                                return Err(
                                    "panel returned a non-JSON response after session refresh"
                                        .into(),
                                );
                            }
                            auth.csrf.clear();
                            auth.logged_in = false;
                            self.login_locked(&mut auth).await?;
                            auth_retry = true;
                            continue;
                        }
                    };
                    if payload.get("success").and_then(Value::as_bool) == Some(false) {
                        log_panel_failure(
                            path,
                            "success_false",
                            if auth_retry {
                                "exhausted"
                            } else {
                                "relogin_retry"
                            },
                        );
                        if auth_retry {
                            return Err("panel rejected the refreshed session".into());
                        }
                        auth.csrf.clear();
                        auth.logged_in = false;
                        self.login_locked(&mut auth).await?;
                        auth_retry = true;
                        continue;
                    }
                    return Ok(payload);
                }
                Err(error) => {
                    let kind = if is_connection_reset(&error) {
                        "connection_reset"
                    } else if error.is_timeout() {
                        "timeout"
                    } else if error.is_connect() {
                        "connect"
                    } else {
                        "transport"
                    };
                    log_panel_failure(
                        path,
                        kind,
                        if transient_retry {
                            "exhausted"
                        } else {
                            "retry"
                        },
                    );
                    if transient_retry {
                        return Err(if is_connection_reset(&error) {
                            "panel connection failed after retry".into()
                        } else {
                            "panel network error".into()
                        });
                    }
                    transient_retry = true;
                    if is_connection_reset(&error) {
                        auth.csrf.clear();
                        auth.logged_in = false;
                        self.login_locked(&mut auth).await?;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
    }

    async fn request_with_api_token(
        &self,
        method: Method,
        path: &str,
        form: bool,
    ) -> Result<Value, String> {
        let mut transient_retry = false;
        loop {
            let url = format!("{}{}", self.base, path);
            let mut req = self
                .client
                .request(method.clone(), &url)
                .header(header::ACCEPT, "application/json")
                .bearer_auth(&self.api_token);
            if method == Method::POST {
                req = req
                    .header(header::ORIGIN, &self.origin)
                    .header(header::REFERER, format!("{}/panel/clients", self.base))
                    .header("X-Requested-With", "XMLHttpRequest")
                    .header(
                        header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded; charset=UTF-8",
                    );
                req = if form {
                    req.form(&[("page", "1")])
                } else {
                    req.body("")
                };
            }
            match req.send().await {
                Ok(response) => {
                    let status = response.status();
                    if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                        log_panel_failure(
                            path,
                            &format!("http_{}", status.as_u16()),
                            if transient_retry {
                                "exhausted"
                            } else {
                                "retry"
                            },
                        );
                        if !transient_retry {
                            transient_retry = true;
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            continue;
                        }
                        return Err(format!("panel HTTP {}", status));
                    }
                    if !status.is_success() {
                        log_panel_failure(path, &format!("http_{}", status.as_u16()), "none");
                        return Err(format!("panel HTTP {}", status));
                    }
                    let body = match response.bytes().await {
                        Ok(body) => body,
                        Err(error) => {
                            let kind = if is_connection_reset(&error) {
                                "connection_reset"
                            } else if error.is_timeout() {
                                "timeout"
                            } else {
                                "response_decode"
                            };
                            log_panel_failure(
                                path,
                                kind,
                                if transient_retry {
                                    "exhausted"
                                } else {
                                    "retry"
                                },
                            );
                            if !transient_retry {
                                transient_retry = true;
                                tokio::time::sleep(Duration::from_millis(250)).await;
                                continue;
                            }
                            return Err("panel response decode error".into());
                        }
                    };
                    let payload = serde_json::from_slice::<Value>(&body).map_err(|_| {
                        log_panel_failure(path, "non_json_response", "none");
                        "invalid panel JSON".to_string()
                    })?;
                    if payload.get("success").and_then(Value::as_bool) == Some(false) {
                        log_panel_failure(path, "success_false", "none");
                        return Err("panel API rejected request".into());
                    }
                    return Ok(payload);
                }
                Err(error) => {
                    let kind = if is_connection_reset(&error) {
                        "connection_reset"
                    } else if error.is_timeout() {
                        "timeout"
                    } else if error.is_connect() {
                        "connect"
                    } else {
                        "transport"
                    };
                    log_panel_failure(
                        path,
                        kind,
                        if transient_retry {
                            "exhausted"
                        } else {
                            "retry"
                        },
                    );
                    if !transient_retry {
                        transient_retry = true;
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        continue;
                    }
                    return Err("panel network error".into());
                }
            }
        }
    }

    async fn snapshot(&self) -> Result<(Vec<Value>, Vec<String>, usize), String> {
        if let Some((at, rows, online, count)) = self.cache.lock().await.as_ref() {
            if at.elapsed() < self.cache_ttl {
                return Ok((rows.clone(), online.clone(), *count));
            }
        }
        let mut rows = Vec::new();
        let mut online = Vec::new();
        let mut online_count = 0;
        let mut page = 1;
        loop {
            let data = self
                .request(
                    Method::GET,
                    &format!("/panel/api/clients/list/paged?page={page}&pageSize=100"),
                    false,
                )
                .await?;
            let root = obj(&data);
            if let Some(list) = root.as_array().or_else(|| {
                root.get("clients")
                    .or(root.get("items"))
                    .or(root.get("list"))
                    .and_then(Value::as_array)
            }) {
                rows.extend(list.clone());
            }
            if let Some(summary) = root.get("summary") {
                if let Some(items) = summary.get("online").and_then(Value::as_array) {
                    online = items
                        .iter()
                        .filter_map(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| v.get("email")?.as_str().map(str::to_string))
                        })
                        .collect();
                }
                online_count = summary
                    .get("onlineCount")
                    .map(number)
                    .unwrap_or(online.len() as u64) as usize;
            }
            let total = root.get("total").map(number).unwrap_or(rows.len() as u64) as usize;
            let page_size = root.get("pageSize").map(number).unwrap_or(100) as usize;
            if rows.len() >= total || total == 0 || page_size == 0 {
                break;
            }
            page += 1;
            if page > 1000 {
                break;
            }
        }
        *self.cache.lock().await =
            Some((Instant::now(), rows.clone(), online.clone(), online_count));
        Ok((rows, online, online_count))
    }

    async fn client(&self, sub_id: &str) -> Result<Option<ClientInfo>, String> {
        let (rows, online, _) = self.snapshot().await?;
        let item = rows
            .iter()
            .find(|r| r.get("subId").and_then(Value::as_str) == Some(sub_id));
        let Some(row) = item else {
            return Ok(None);
        };
        let email = row
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let traffic = row.get("traffic").unwrap_or(&Value::Null);
        let up = number(traffic.get("up").unwrap_or(&Value::Null));
        let down = number(traffic.get("down").unwrap_or(&Value::Null));
        let total = number(
            row.get("totalGB")
                .or(traffic.get("total"))
                .unwrap_or(&Value::Null),
        );
        let expiry = row.get("expiryTime").map(number).unwrap_or(0) as i64;
        let ips = if email.is_empty() {
            Vec::new()
        } else {
            self.client_ips(&email).await.unwrap_or_default()
        };
        let (connections, countries) = summarize_ips(&ips);
        let links = self
            .request(
                Method::GET,
                &format!("/panel/api/clients/subLinks/{}", encode_segment(sub_id)),
                false,
            )
            .await;
        let uris = match links {
            Ok(v) => obj(&v)
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect::<Vec<_>>(),
            Err(error) => {
                eprintln!("[panel] subLinks unavailable ({error})");
                Vec::new()
            }
        };
        let configs = uris
            .iter()
            .filter_map(|u| uri_config(u))
            .collect::<Vec<_>>();
        let online = online.iter().any(|e| e.trim().eq_ignore_ascii_case(&email));
        Ok(Some(ClientInfo {
            email,
            enable: truth(row.get("enable").unwrap_or(&Value::Null)),
            upload: up,
            download: down,
            total,
            expiry,
            uris,
            configs,
            online,
            connections,
            countries,
        }))
    }

    async fn client_ips(&self, email: &str) -> Result<Vec<String>, String> {
        let data = self
            .request(
                Method::POST,
                &format!("/panel/api/clients/ips/{}", encode_segment(email)),
                false,
            )
            .await?;
        Ok(extract_ips(obj(&data)))
    }
}

fn is_connection_reset(error: &reqwest::Error) -> bool {
    if error.is_decode() {
        return true;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            if matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            ) {
                return true;
            }
        }
        source = cause.source();
    }
    false
}

fn csrf_from_html(html: &str) -> Option<String> {
    let re = Regex::new(r#"(?is)<meta[^>]*(?:name|property)=["'][^"']*csrf[^"']*["'][^>]*content=["']([^"']+)["']|<meta[^>]*content=["']([^"']+)["'][^>]*(?:name|property)=["'][^"']*csrf[^"']*["']"#).ok()?;
    let caps = re.captures(html)?;
    Some(caps.get(1).or_else(|| caps.get(2))?.as_str().to_string())
}
fn encode_segment(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes())
        .collect::<String>()
        .replace("+", "%20")
}
fn extract_ips(v: &Value) -> Vec<String> {
    if let Some(s) = v.as_str() {
        return vec![s.into()];
    }
    if let Some(a) = v.as_array() {
        return a.iter().flat_map(extract_ips).collect();
    }
    if let Some(o) = v.as_object() {
        for key in ["ips", "items", "list", "logs"] {
            if let Some(n) = o.get(key) {
                return extract_ips(n);
            }
        }
        for key in ["ip", "IP", "addr", "address", "remoteAddr"] {
            if let Some(s) = o.get(key).and_then(Value::as_str) {
                return vec![s.into()];
            }
        }
    }
    Vec::new()
}
fn summarize_ips(raw: &[String]) -> (usize, Vec<Country>) {
    let mut set = HashSet::new();
    for s in raw {
        if let Some(ip) = normalize_ip(s) {
            set.insert(ip);
        }
    }
    let db_path = env::var("GEOIP_DB").unwrap_or_else(|_| "GeoLite2-Country.mmdb".into());
    let db = maxminddb::Reader::open_readfile(db_path).ok();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for ip in &set {
        let code = db
            .as_ref()
            .and_then(|r| {
                r.lookup::<maxminddb::geoip2::Country>(ip.parse().ok()?)
                    .ok()
            })
            .and_then(|c| c.country.and_then(|c| c.iso_code))
            .unwrap_or("XX")
            .to_string();
        *counts.entry(code).or_default() += 1;
    }
    let mut countries = counts
        .into_iter()
        .map(|(code, count)| Country {
            name: if code == "XX" {
                "نامشخص".into()
            } else {
                code.clone()
            },
            code,
            count,
        })
        .collect::<Vec<_>>();
    countries.sort_by(|a, b| b.count.cmp(&a.count).then(a.name.cmp(&b.name)));
    (set.len(), countries)
}
fn normalize_ip(s: &str) -> Option<String> {
    let mut v = s.trim().to_string();
    if v.starts_with('[') {
        v = v.split(']').next()?.trim_start_matches('[').to_string();
    }
    if v.to_ascii_lowercase().starts_with("::ffff:") {
        v = v[7..].to_string();
    }
    if let Some((ip, zone)) = v.split_once('%') {
        let _ = zone;
        v = ip.into();
    }
    let ip = v.parse::<std::net::IpAddr>().ok()?;
    Some(if ip.is_loopback() && ip.is_ipv6() {
        "127.0.0.1".into()
    } else {
        ip.to_string()
    })
}

fn log_panel_failure(path: &str, failure: &str, retry: &str) {
    let endpoint = if path.starts_with("/panel/api/clients/subLinks/") {
        "/panel/api/clients/subLinks/:subId"
    } else if path.starts_with("/panel/api/clients/ips/") {
        "/panel/api/clients/ips/:email"
    } else {
        path.split('?').next().unwrap_or(path)
    };
    eprintln!(
        r#"{{"event":"panel_api_failure","endpoint":"{}","kind":"{}","retry":"{}"}}"#,
        endpoint, failure, retry
    );
}

fn extract_trusted_client_ip(headers: &HeaderMap, trust_proxy: bool) -> Option<String> {
    if !trust_proxy {
        return None;
    }
    if let Some(ip) = headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(normalize_ip)
    {
        return Some(ip);
    }
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        // TRUST_PROXY=1 trusts the immediate reverse proxy, so the closest
        // forwarded hop is the rightmost address in the XFF chain.
        .and_then(|chain| chain.rsplit(',').next())
        .and_then(normalize_ip)
}

fn subscription_url(headers: &HeaderMap, state: &AppState, id: &str) -> String {
    if !state.public_sub_url.is_empty() {
        return if state.sub_path.is_empty() {
            format!(
                "{}/{}",
                state.public_sub_url.trim_end_matches('/'),
                encode_segment(id)
            )
        } else {
            format!(
                "{}/{}/{}",
                state.public_sub_url.trim_end_matches('/'),
                state.sub_path,
                encode_segment(id)
            )
        };
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("https")
        .split(',')
        .next()
        .unwrap_or("https")
        .trim();
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    if state.sub_path.is_empty() {
        format!("{}://{}/{}", proto, host, encode_segment(id))
    } else {
        format!(
            "{}://{}/{}/{}",
            proto,
            host,
            state.sub_path,
            encode_segment(id)
        )
    }
}
fn json_error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error":msg}))).into_response()
}
async fn client_api(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !token_ok(&id) {
        return json_error(StatusCode::NOT_FOUND, "Not found");
    }
    match s.panel.client(&id).await {
        Ok(Some(c)) => {
            let config = c.configs.iter().map(|x| json!({"remark":x.remark,"protocol":x.protocol,"network":x.network,"security":x.security,"uri":x.uri})).collect::<Vec<_>>();
            let response = json!({"email":c.email,"enable":c.enable,"upload":c.upload,"download":c.download,"total":c.total,"expiryTime":c.expiry,"subscriptionUrl":subscription_url(&headers,&s,&id),"vlessUri":c.configs.iter().find(|x|x.protocol=="VLESS").or(c.configs.first()).map(|x|x.uri.as_str()).unwrap_or(""),"configs":config,"online":c.online,"connections":c.connections,"countries":c.countries});
            let mut r = Json(response).into_response();
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "Not found"),
        Err(_) => json_error(StatusCode::BAD_GATEWAY, "Upstream panel is unavailable"),
    }
}
async fn health() -> impl IntoResponse {
    Json(json!({"ok":true}))
}
async fn config(State(s): State<AppState>) -> Response {
    let mut r = Json(s.public).into_response();
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    r
}
async fn subscription(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("text/html")
    {
        return spa(&s).await;
    }
    if !token_ok(&id) {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    let client = match s.panel.client(&id).await {
        Ok(Some(c)) => c,
        Ok(None) => return (StatusCode::NOT_FOUND, "Not found").into_response(),
        Err(_) => return (StatusCode::BAD_GATEWAY, "Service unavailable").into_response(),
    };
    if client.uris.is_empty() {
        return (StatusCode::CONFLICT, "Subscription has no usable config").into_response();
    }
    let body = STANDARD.encode(client.uris.join("\n"));
    let expire = if client.expiry > 0 {
        client.expiry / 1000
    } else {
        0
    };
    let title = STANDARD.encode(client.email.as_bytes());
    let mut r = Response::new(Body::from(body));
    *r.status_mut() = StatusCode::OK;
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        "subscription-userinfo",
        HeaderValue::from_str(&format!(
            "upload={}; download={}; total={}; expire={}",
            client.upload, client.download, client.total, expire
        ))
        .unwrap(),
    );
    h.insert(
        "profile-update-interval",
        HeaderValue::from_str(&s.public.profile_update_interval.to_string()).unwrap(),
    );
    h.insert(
        "profile-title",
        HeaderValue::from_str(&format!("base64:{}", title)).unwrap(),
    );
    h.insert(
        "profile-web-page-url",
        HeaderValue::from_str(&subscription_url(&headers, &s, &id))
            .unwrap_or(HeaderValue::from_static("")),
    );
    r
}
async fn spa(s: &AppState) -> Response {
    match tokio::fs::read(format!("{}/index.html", s.client_dist)).await {
        Ok(b) => {
            let mut r = Response::new(Body::from(b));
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "The client build is missing.",
        )
            .into_response(),
    }
}
async fn root(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("text/html")
    {
        spa(&s).await
    } else {
        Json(json!({"ok":true})).into_response()
    }
}
async fn security_headers(req: Request<Body>, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    r
}

async fn public_rate_limit(
    State(limiter): State<RateLimiter>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path();
    let segments = path.split('/').filter(|v| !v.is_empty()).count();
    let protected = path.starts_with("/api/client/")
        || (segments == 2 && !path.starts_with("/api/") && !path.starts_with("/assets/"));
    let html = req
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("text/html");
    if !protected || html {
        return next.run(req).await;
    }
    let ip = extract_trusted_client_ip(req.headers(), limiter.trust_proxy)
        .or_else(|| {
            req.extensions()
                .get::<axum::extract::ConnectInfo<SocketAddr>>()
                .map(|v| v.0.ip().to_string())
        })
        .unwrap_or_else(|| "unknown".into());
    let path_is_api = path.starts_with("/api/");
    let verdict = limiter.check(&ip).await;
    if let Err(retry_after) = verdict {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ip.hash(&mut hasher);
        let client_key = format!("{:08x}", hasher.finish() as u32);
        eprintln!(
            r#"{{"event":"rate_limit_block","client":"{}","retry_after":{}}}"#,
            client_key, retry_after
        );
        let mut response = if path_is_api {
            (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error":"Too many requests","retryAfter":retry_after})),
            )
                .into_response()
        } else {
            (StatusCode::TOO_MANY_REQUESTS, "Too many requests").into_response()
        };
        response.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from_str(&retry_after.to_string()).unwrap(),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return response;
    }
    let response = next.run(req).await;
    limiter.record(&ip, response.status()).await;
    response
}

fn app_router(state: AppState) -> Router {
    let subscription_route = if state.sub_path.is_empty() {
        "/:token".to_string()
    } else {
        format!("/{}/:token", state.sub_path)
    };
    let limiter = state.limiter.clone();
    Router::new()
        .route("/api/public-config", get(config))
        .route("/api/client/:token", get(client_api))
        .route("/api/health", get(health))
        .route("/health", get(health))
        .route(&subscription_route, get(subscription))
        .route("/", get(root))
        .fallback_service(ServeDir::new(&state.client_dist).append_index_html_on_directories(true))
        .with_state(state)
        .layer(middleware::from_fn_with_state(limiter, public_rate_limit))
        .layer(middleware::from_fn(security_headers))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
}

#[tokio::main]
async fn main() {
    dotenvy_load();
    if env::args().any(|a| a == "--healthcheck") {
        std::process::exit(healthcheck().await);
    }
    let port = env_string("PORT", "3000").parse::<u16>().unwrap_or(3000);
    let sub_path = env::var("SUB_PATH")
        .unwrap_or_else(|_| "sub".into())
        .trim_matches('/')
        .to_string();
    let public = PublicConfig {
        app_title: env_string("APP_TITLE", "پنل اشتراک"),
        announcement: Announcement {
            enabled: env_bool("ANNOUNCEMENT_ENABLED", true),
            title: env_string("ANNOUNCEMENT_TITLE", "اطلاعیه مهم"),
            text: env_string("ANNOUNCEMENT_TEXT", ""),
        },
        footer: Footer {
            author_name: env_string("FOOTER_AUTHOR_NAME", "VPNacho"),
            author_url: env_string("FOOTER_AUTHOR_URL", "https://github.com/VPNacho"),
        },
        enable_home_lookup: env_bool("ENABLE_HOME_LOOKUP", true),
        profile_update_interval: env_string("PROFILE_UPDATE_INTERVAL", "12")
            .parse()
            .unwrap_or(12),
        sub_path: sub_path.clone(),
    };
    let state = AppState {
        panel: Panel::new(),
        public,
        sub_path,
        public_sub_url: env_string("PUBLIC_SUB_URL", ""),
        client_dist: env_string("CLIENT_DIST", "../client/dist"),
        limiter: RateLimiter::from_env(),
    };
    let auth_mode = if state.panel.api_token.is_empty() {
        "session"
    } else {
        "api-token"
    };
    let geoip_path = env::var("GEOIP_DB").unwrap_or_else(|_| "GeoLite2-Country.mmdb".into());
    let geoip_status = if maxminddb::Reader::open_readfile(geoip_path).is_ok() {
        "loaded"
    } else {
        "disabled"
    };
    eprintln!(
        r#"{{"event":"server_start","bind":"0.0.0.0:{}","auth_mode":"{}","geoip":"{}","sub_path":"{}"}}"#,
        port,
        auth_mode,
        geoip_status,
        if state.sub_path.is_empty() {
            "(root)"
        } else {
            &state.sub_path
        }
    );
    let app = app_router(state);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
    axum::serve(listener, app).await.expect("serve");
}
fn dotenvy_load() {
    let path = env::var("DOTENV_CONFIG_PATH").unwrap_or_else(|_| "../.env".into());
    let _ = dotenvy::from_path(path);
}
async fn healthcheck() -> i32 {
    let port = env_string("PORT", "3000");
    match Client::new()
        .get(format!("http://127.0.0.1:{port}/health"))
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        Ok(r) if r.status() == StatusCode::OK => 0,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::{Query, State as AxumState},
        routing::{get, post},
        Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{fs, path::PathBuf};
    use tokio::net::TcpListener;

    struct TestClientDist {
        path: PathBuf,
    }

    impl TestClientDist {
        fn new() -> Self {
            static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "xui-portal-test-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).expect("create temporary SPA directory");
            fs::write(
                path.join("index.html"),
                "<!doctype html><html><body>portal</body></html>",
            )
            .expect("write temporary SPA index");
            Self { path }
        }

        fn as_string(&self) -> String {
            self.path.to_string_lossy().into_owned()
        }
    }

    impl Drop for TestClientDist {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn only_subids_are_accepted() {
        assert!(token_ok("zb022q9umyu7lb05"));
        assert!(!token_ok("@VPNacho"));
    }
    #[test]
    fn ips_are_deduplicated_and_never_serialized() {
        let ips = vec!["2.182.70.80".into(), "2.182.70.80".into(), "1.2.3.4".into()];
        let (n, c) = summarize_ips(&ips);
        assert_eq!(n, 2);
        let out = serde_json::to_string(&c).unwrap();
        assert!(!out.contains("2.182.70.80"));
    }
    #[test]
    fn uri_config_shape() {
        let c = uri_config("vless://uuid@host:443?type=ws&security=tls#hello").unwrap();
        assert_eq!(c.protocol, "VLESS");
        assert_eq!(c.network, "ws");
        assert_eq!(c.remark, "hello");
    }
    #[test]
    fn csrf_meta() {
        assert_eq!(
            csrf_from_html(r#"<meta name="csrf-token" content="rotated">"#).as_deref(),
            Some("rotated")
        );
    }
    #[test]
    fn trusted_proxy_ip_uses_rightmost_xff_or_cloudflare_address() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("198.51.100.1, 203.0.113.9"),
        );
        assert_eq!(
            extract_trusted_client_ip(&headers, true).as_deref(),
            Some("203.0.113.9")
        );
        headers.insert("cf-connecting-ip", HeaderValue::from_static("192.0.2.44"));
        assert_eq!(
            extract_trusted_client_ip(&headers, true).as_deref(),
            Some("192.0.2.44")
        );
        assert_eq!(extract_trusted_client_ip(&headers, false), None);
    }

    #[derive(Clone, Default)]
    struct Mock {
        logins: Arc<AtomicUsize>,
        clients_pages: Arc<AtomicUsize>,
        ips_calls: Arc<AtomicUsize>,
        reject_first_ips: bool,
        valid_posts: Arc<AtomicUsize>,
        external_hits: Arc<AtomicUsize>,
        origin: String,
        paginate: bool,
        expire_list_once: bool,
        list_calls: Arc<AtomicUsize>,
        expected_token: String,
    }

    async fn login_page() -> impl IntoResponse {
        (
            [(header::CONTENT_TYPE, "text/html")],
            r#"<meta name="csrf-token" content="login-csrf">"#,
        )
    }
    async fn login(AxumState(m): AxumState<Mock>, headers: HeaderMap) -> impl IntoResponse {
        assert_eq!(
            headers.get("x-csrf-token").and_then(|v| v.to_str().ok()),
            Some("login-csrf")
        );
        assert_eq!(
            headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()),
            Some(m.origin.as_str())
        );
        assert_eq!(
            headers.get(header::REFERER).and_then(|v| v.to_str().ok()),
            Some(format!("{}/", m.origin).as_str())
        );
        assert_eq!(
            headers
                .get("x-requested-with")
                .and_then(|v| v.to_str().ok()),
            Some("XMLHttpRequest")
        );
        m.logins.fetch_add(1, Ordering::SeqCst);
        (
            StatusCode::OK,
            [(header::SET_COOKIE, "sid=authenticated; Path=/")],
            r#"{"success":true}"#,
        )
    }
    async fn clients_page(AxumState(m): AxumState<Mock>) -> impl IntoResponse {
        m.clients_pages.fetch_add(1, Ordering::SeqCst);
        (
            [(header::CONTENT_TYPE, "text/html")],
            r#"<meta name="csrf-token" content="rotated-csrf">"#,
        )
    }
    async fn paged(
        AxumState(m): AxumState<Mock>,
        Query(params): Query<HashMap<String, String>>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        if !m.expected_token.is_empty() {
            assert_eq!(
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok()),
                Some(format!("Bearer {}", m.expected_token).as_str())
            );
        }
        let call = m.list_calls.fetch_add(1, Ordering::SeqCst);
        if m.expire_list_once && call == 0 {
            return (StatusCode::FOUND, [(header::LOCATION, "/login")]).into_response();
        }
        let page = params
            .get("page")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1);
        let mut clients = Vec::new();
        if m.paginate && page == 1 {
            for n in 0..100 {
                clients.push(json!({"subId":format!("other-client-{n:03}"),"email":format!("person-{n}@example.test"),"enable":true,"traffic":{"up":0,"down":0,"total":0},"expiryTime":0}));
            }
        } else {
            clients.push(json!({"subId":"zb022q9umyu7lb05","email":"@VPNacho","enable":true,"traffic":{"up":12,"down":34,"total":500},"expiryTime":0}));
        }
        Json(
            json!({"success":true,"obj":{"clients":clients,"total":if m.paginate {101}else{1},"pageSize":100,"summary":{"online":["  @VPNacho "],"onlineCount":1}}}),
        ).into_response()
    }
    async fn links(AxumState(m): AxumState<Mock>, headers: HeaderMap) -> impl IntoResponse {
        if !m.expected_token.is_empty() {
            assert_eq!(
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok()),
                Some(format!("Bearer {}", m.expected_token).as_str())
            );
        }
        Json(json!({"success":true,"obj":["vless://uuid@host:443?type=ws&security=tls#main"]}))
    }
    async fn ips(AxumState(m): AxumState<Mock>, headers: HeaderMap) -> impl IntoResponse {
        if !m.expected_token.is_empty() {
            assert_eq!(
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok()),
                Some(format!("Bearer {}", m.expected_token).as_str())
            );
            assert_eq!(
                headers
                    .get("x-requested-with")
                    .and_then(|v| v.to_str().ok()),
                Some("XMLHttpRequest")
            );
            m.ips_calls.fetch_add(1, Ordering::SeqCst);
            return Json(json!({"success":true,"obj":[]})).into_response();
        }
        let expected_origin = headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(expected_origin, m.origin);
        assert_eq!(
            headers.get(header::REFERER).and_then(|v| v.to_str().ok()),
            Some(format!("{}/panel/clients", m.origin).as_str())
        );
        assert_eq!(
            headers.get("x-csrf-token").and_then(|v| v.to_str().ok()),
            Some("rotated-csrf")
        );
        assert_eq!(
            headers
                .get("x-requested-with")
                .and_then(|v| v.to_str().ok()),
            Some("XMLHttpRequest")
        );
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/x-www-form-urlencoded; charset=UTF-8")
        );
        let call = m.ips_calls.fetch_add(1, Ordering::SeqCst);
        if m.reject_first_ips && call == 0 {
            return (StatusCode::FORBIDDEN, Json(json!({"success":false}))).into_response();
        }
        m.valid_posts.fetch_add(1, Ordering::SeqCst);
        Json(json!({"success":true,"obj":[{"ip":"2.182.70.80","time":"2026-12-04 14:27:43","node":""},{"ip":"2.182.70.80"},{"ip":"1.2.3.4"}]})).into_response()
    }
    async fn external(AxumState(m): AxumState<Mock>) -> impl IntoResponse {
        m.external_hits.fetch_add(1, Ordering::SeqCst);
        "unexpected"
    }

    async fn mock_panel(
        reject_first_ips: bool,
        paginate: bool,
        expire_list_once: bool,
    ) -> (Arc<Panel>, Mock, tokio::task::JoinHandle<()>) {
        mock_panel_with_token(reject_first_ips, paginate, expire_list_once, "").await
    }

    async fn mock_panel_with_token(
        reject_first_ips: bool,
        paginate: bool,
        expire_list_once: bool,
        api_token: &str,
    ) -> (Arc<Panel>, Mock, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let mock = Mock {
            reject_first_ips,
            origin: base.clone(),
            paginate,
            expire_list_once,
            expected_token: api_token.to_string(),
            ..Mock::default()
        };
        let router = Router::new()
            .route("/", get(login_page))
            .route("/login", post(login))
            .route("/panel/clients", get(clients_page))
            .route("/panel/api/clients/list/paged", get(paged))
            .route("/panel/api/clients/subLinks/:id", get(links))
            .route("/panel/api/clients/ips/:email", post(ips))
            .route("/external-subscription", get(external))
            .with_state(mock.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let panel = Arc::new(Panel {
            base: base.clone(),
            origin: base,
            username: "u".into(),
            password: "p".into(),
            api_token: api_token.into(),
            client: Client::builder()
                .cookie_store(true)
                .redirect(reqwest::redirect::Policy::none())
                .pool_idle_timeout(Duration::from_secs(30))
                .tcp_keepalive(Duration::from_secs(30))
                .build()
                .unwrap(),
            auth: Mutex::new(Auth::default()),
            cache: Mutex::new(None),
            cache_ttl: Duration::from_secs(30),
        });
        (panel, mock, task)
    }

    #[tokio::test]
    async fn panel_flow_uses_rotated_csrf_and_never_returns_ips() {
        let (panel, mock, task) = mock_panel(false, false, false).await;
        let c = panel.client("zb022q9umyu7lb05").await.unwrap().unwrap();
        assert!(c.online);
        assert_eq!(c.connections, 2);
        assert_eq!(c.configs[0].protocol, "VLESS");
        assert_eq!(mock.valid_posts.load(Ordering::SeqCst), 1);
        assert_eq!(mock.logins.load(Ordering::SeqCst), 1);
        let serialized = serde_json::to_string(&c.countries).unwrap();
        assert!(!serialized.contains("2.182.70.80"));
        assert_eq!(mock.external_hits.load(Ordering::SeqCst), 0);
        task.abort();
    }

    #[tokio::test]
    async fn forbidden_post_causes_one_fresh_login_and_retry() {
        let (panel, mock, task) = mock_panel(true, false, false).await;
        let ips = panel.client_ips("@VPNacho").await.unwrap();
        assert_eq!(ips.len(), 3);
        assert_eq!(mock.logins.load(Ordering::SeqCst), 2);
        assert_eq!(mock.ips_calls.load(Ordering::SeqCst), 2);
        assert_eq!(mock.valid_posts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn redirected_expired_list_session_relogs_and_recovers_http_200() {
        let (panel, mock, panel_task) = mock_panel(false, false, true).await;
        let public = PublicConfig {
            app_title: "Portal".into(),
            announcement: Announcement {
                enabled: false,
                title: String::new(),
                text: String::new(),
            },
            footer: Footer {
                author_name: String::new(),
                author_url: String::new(),
            },
            enable_home_lookup: true,
            profile_update_interval: 12,
            sub_path: "sub".into(),
        };
        let app = app_router(AppState {
            panel,
            public,
            sub_path: "sub".into(),
            public_sub_url: String::new(),
            client_dist: String::new(),
            limiter: RateLimiter::from_env(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let http_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let response = Client::new()
            .get(format!("http://{addr}/api/client/zb022q9umyu7lb05"))
            .send()
            .await
            .unwrap();
        let response_status = response.status();
        let response_body = response.text().await.unwrap();
        assert_eq!(
            response_status,
            StatusCode::OK,
            "{response_body} list={} login={}",
            mock.list_calls.load(Ordering::SeqCst),
            mock.logins.load(Ordering::SeqCst)
        );
        let data: Value = serde_json::from_str(&response_body).unwrap();
        assert_eq!(data.get("email").and_then(Value::as_str), Some("@VPNacho"));
        assert_eq!(mock.list_calls.load(Ordering::SeqCst), 2);
        assert_eq!(mock.logins.load(Ordering::SeqCst), 2);
        http_task.abort();
        panel_task.abort();
    }

    #[tokio::test]
    async fn api_token_auth_skips_session_flow_and_serves_both_public_routes() {
        let token = "test-panel-api-token";
        let (panel, mock, panel_task) = mock_panel_with_token(false, false, false, token).await;
        let public = PublicConfig {
            app_title: "Portal".into(),
            announcement: Announcement {
                enabled: false,
                title: String::new(),
                text: String::new(),
            },
            footer: Footer {
                author_name: String::new(),
                author_url: String::new(),
            },
            enable_home_lookup: true,
            profile_update_interval: 12,
            sub_path: "cars".into(),
        };
        let app = app_router(AppState {
            panel,
            public,
            sub_path: "cars".into(),
            public_sub_url: String::new(),
            client_dist: String::new(),
            limiter: RateLimiter::from_env(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let http_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = Client::new();
        let client_response = http
            .get(format!("http://{addr}/api/client/zb022q9umyu7lb05"))
            .send()
            .await
            .unwrap();
        assert_eq!(client_response.status(), StatusCode::OK);
        let client_json: Value =
            serde_json::from_slice(&client_response.bytes().await.unwrap()).unwrap();
        assert_eq!(
            client_json.get("email").and_then(Value::as_str),
            Some("@VPNacho")
        );
        let subscription_response = http
            .get(format!("http://{addr}/cars/zb022q9umyu7lb05"))
            .header(header::ACCEPT, "*/*")
            .send()
            .await
            .unwrap();
        assert_eq!(subscription_response.status(), StatusCode::OK);
        assert!(!STANDARD
            .decode(subscription_response.bytes().await.unwrap())
            .unwrap()
            .is_empty());
        assert_eq!(mock.logins.load(Ordering::SeqCst), 0);
        assert_eq!(mock.clients_pages.load(Ordering::SeqCst), 0);
        assert!(mock.list_calls.load(Ordering::SeqCst) >= 1);
        assert!(mock.ips_calls.load(Ordering::SeqCst) >= 1);
        http_task.abort();
        panel_task.abort();
    }

    #[tokio::test]
    async fn public_routes_keep_html_and_subscription_modes_and_reject_email_tokens() {
        let (panel, mock, panel_task) = mock_panel(false, true, false).await;
        let client_dist = TestClientDist::new();
        let public = PublicConfig {
            app_title: "Portal".into(),
            announcement: Announcement {
                enabled: false,
                title: "".into(),
                text: "".into(),
            },
            footer: Footer {
                author_name: "".into(),
                author_url: "".into(),
            },
            enable_home_lookup: true,
            profile_update_interval: 12,
            sub_path: "cars".into(),
        };
        let app = app_router(AppState {
            panel,
            public,
            sub_path: "cars".into(),
            public_sub_url: String::new(),
            client_dist: client_dist.as_string(),
            limiter: RateLimiter::from_env(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = Client::new();

        let email = http
            .get(format!("http://{addr}/api/client/%40VPNacho"))
            .send()
            .await
            .unwrap();
        assert_eq!(email.status(), StatusCode::NOT_FOUND);
        assert!(!email.text().await.unwrap().contains("@VPNacho"));

        let html = http
            .get(format!("http://{addr}/cars/zb022q9umyu7lb05"))
            .header(header::ACCEPT, "text/html")
            .send()
            .await
            .unwrap();
        assert_eq!(html.status(), StatusCode::OK);
        assert!(html
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/html"));

        let subscription = http
            .get(format!("http://{addr}/cars/zb022q9umyu7lb05"))
            .header(header::ACCEPT, "*/*")
            .header("x-forwarded-proto", "https")
            .header("x-forwarded-host", "veneno.veneno.cyou")
            .send()
            .await
            .unwrap();
        assert_eq!(subscription.status(), StatusCode::OK);
        let userinfo = subscription
            .headers()
            .get("subscription-userinfo")
            .unwrap()
            .clone();
        let payload = STANDARD.decode(subscription.text().await.unwrap()).unwrap();
        assert_eq!(
            String::from_utf8(payload).unwrap(),
            "vless://uuid@host:443?type=ws&security=tls#main"
        );
        assert_eq!(userinfo, "upload=12; download=34; total=500; expire=0");
        assert_eq!(mock.external_hits.load(Ordering::SeqCst), 0);
        task.abort();
        panel_task.abort();
    }

    #[test]
    fn forwarded_origin_and_sub_path_are_composed_without_fetching() {
        let h = HeaderMap::from_iter([
            (header::HOST, HeaderValue::from_static("internal:3000")),
            (
                header::HeaderName::from_static("x-forwarded-proto"),
                HeaderValue::from_static("https"),
            ),
            (
                header::HeaderName::from_static("x-forwarded-host"),
                HeaderValue::from_static("veneno.veneno.cyou"),
            ),
        ]);
        let state = AppState {
            panel: Panel::new(),
            public: PublicConfig {
                app_title: String::new(),
                announcement: Announcement {
                    enabled: false,
                    title: String::new(),
                    text: String::new(),
                },
                footer: Footer {
                    author_name: String::new(),
                    author_url: String::new(),
                },
                enable_home_lookup: false,
                profile_update_interval: 12,
                sub_path: "cars".into(),
            },
            sub_path: "cars".into(),
            public_sub_url: String::new(),
            client_dist: String::new(),
            limiter: RateLimiter::from_env(),
        };
        assert_eq!(
            subscription_url(&h, &state, "zb022q9umyu7lb05"),
            "https://veneno.veneno.cyou/cars/zb022q9umyu7lb05"
        );
    }
}
