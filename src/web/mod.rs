use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use totp_rs::Algorithm;

use crate::namespace::{self, NamespaceStore};
use crate::qr;
use crate::storage::AccountStore;
use crate::totp::TfaTotp;

pub const DEFAULT_WEB_HOST: &str = "127.0.0.1";
pub const DEFAULT_WEB_PORT: u16 = 4420;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 32;
const MAX_SESSIONS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const SESSION_COOKIE_NAME: &str = "tfa_session";
const CSP_HEADER: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src 'self' blob: data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'";
const DASHBOARD_HTML: &str = include_str!("dashboard.html");

#[derive(Debug, Clone)]
pub struct WebServerConfig {
    pub host: String,
    pub port: u16,
    pub initial_namespace: String,
    pub all_namespaces: bool,
    pub version: String,
}

impl Default for WebServerConfig {
    fn default() -> Self {
        Self {
            host: DEFAULT_WEB_HOST.to_string(),
            port: DEFAULT_WEB_PORT,
            initial_namespace: namespace::DEFAULT_NAMESPACE.to_string(),
            all_namespaces: false,
            version: env!("PROJECT_VERSION").to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebAccountEntry {
    pub namespace: String,
    pub account: String,
    pub account_type: String,
    pub token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
    pub ttl: u64,
    pub period: u64,
    pub digits: u8,
    pub algorithm: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebAccountsResponse {
    pub version: String,
    pub server_time: u64,
    pub active_namespace: String,
    pub all_namespaces: bool,
    pub namespaces: Vec<String>,
    pub accounts: Vec<WebAccountEntry>,
}

#[derive(Debug, Deserialize)]
struct AuthRequest {
    token: String,
}

struct HttpRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status_code: u16,
    reason: &'static str,
    content_type: &'static str,
    extra_headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn new(
        status_code: u16,
        reason: &'static str,
        content_type: &'static str,
        body: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            status_code,
            reason,
            content_type,
            extra_headers: Vec::new(),
            body: body.into(),
        }
    }

    fn json(status_code: u16, reason: &'static str, payload: &impl Serialize) -> Self {
        let body = serde_json::to_vec(payload)
            .unwrap_or_else(|_| br#"{"error":"serialization_error"}"#.to_vec());
        Self::new(status_code, reason, "application/json; charset=utf-8", body)
    }

    fn error(status_code: u16, reason: &'static str, message: &str) -> Self {
        let body = serde_json::to_vec(&serde_json::json!({ "error": message }))
            .unwrap_or_else(|_| br#"{"error":"error"}"#.to_vec());
        Self::new(status_code, reason, "application/json; charset=utf-8", body)
    }

    fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    fn write_to(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n\
             Content-Type: {}\r\n\
             Content-Length: {}\r\n\
             Cache-Control: no-store\r\n\
             X-Content-Type-Options: nosniff\r\n\
             X-Frame-Options: DENY\r\n\
             Referrer-Policy: no-referrer\r\n\
             Content-Security-Policy: {}\r\n\
             Connection: close\r\n",
            self.status_code,
            self.reason,
            self.content_type,
            self.body.len(),
            CSP_HEADER
        );
        for (name, value) in &self.extra_headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(&self.body)?;
        stream.flush()
    }
}

struct ServerState {
    actual_port: u16,
    is_loopback: bool,
    bootstrap_token: String,
    sessions: Vec<String>,
    config: WebServerConfig,
}

struct ConnectionGuard(Arc<AtomicUsize>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn generate_random_hex_token() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    hex::encode(bytes)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_valid_host(host: &str, port: u16) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    if lower == format!("localhost:{port}")
        || lower == format!("127.0.0.1:{port}")
        || lower == format!("[::1]:{port}")
    {
        return true;
    }
    port == 80 && (lower == "localhost" || lower == "127.0.0.1" || lower == "[::1]")
}

fn is_valid_origin(origin: &str, port: u16) -> bool {
    let lower = origin.trim().to_ascii_lowercase();
    if lower == format!("http://localhost:{port}")
        || lower == format!("http://127.0.0.1:{port}")
        || lower == format!("http://[::1]:{port}")
    {
        return true;
    }
    port == 80
        && (lower == "http://localhost" || lower == "http://127.0.0.1" || lower == "http://[::1]")
}

fn is_valid_remote_host(host: &str) -> bool {
    let trimmed = host.trim();
    !trimmed.is_empty()
        && !trimmed
            .chars()
            .any(|c| c.is_ascii_whitespace() || c.is_ascii_control())
}

fn normalize_authority(authority: &str, default_port: u16) -> String {
    let lower = authority.trim().to_ascii_lowercase();
    let suffix = format!(":{default_port}");
    if let Some(stripped) = lower.strip_suffix(&suffix) {
        stripped.to_string()
    } else {
        lower
    }
}

fn is_valid_remote_origin(origin: &str, host: &str) -> bool {
    let Ok(parsed) = url::Url::parse(origin.trim()) else {
        return false;
    };
    let default_port = match parsed.scheme() {
        "http" => 80,
        "https" => 443,
        _ => return false,
    };
    let Some(origin_host) = parsed.host_str() else {
        return false;
    };
    let origin_authority = match parsed.port() {
        Some(p) => format!("{origin_host}:{p}"),
        None => origin_host.to_string(),
    };
    normalize_authority(&origin_authority, default_port) == normalize_authority(host, default_port)
}

fn format_algorithm(algorithm: Algorithm) -> String {
    match algorithm {
        Algorithm::SHA1 => "SHA1".to_string(),
        Algorithm::SHA256 => "SHA256".to_string(),
        Algorithm::SHA512 => "SHA512".to_string(),
        Algorithm::Steam => "STEAM".to_string(),
        other => format!("{other:?}").to_ascii_uppercase(),
    }
}

fn parse_request_url(target: &str) -> Result<url::Url> {
    let full = if target.starts_with('/') {
        format!("http://localhost{target}")
    } else {
        format!("http://localhost/{target}")
    };
    url::Url::parse(&full).context("Invalid request target")
}

fn is_request_authenticated(req: &HttpRequest, state: &ServerState) -> bool {
    if let Some(auth_header) = req.headers.get("authorization") {
        if let Some((scheme, token)) = auth_header.split_once(' ') {
            if scheme.eq_ignore_ascii_case("bearer")
                && constant_time_eq(token.trim().as_bytes(), state.bootstrap_token.as_bytes())
            {
                return true;
            }
        }
    }

    if let Some(cookie_header) = req.headers.get("cookie") {
        for part in cookie_header.split(';') {
            if let Some((name, value)) = part.trim().split_once('=') {
                if name.trim() == SESSION_COOKIE_NAME {
                    let candidate = value.trim().as_bytes();
                    if state
                        .sessions
                        .iter()
                        .any(|s| constant_time_eq(candidate, s.as_bytes()))
                    {
                        return true;
                    }
                }
            }
        }
    }

    false
}

fn build_account_entry(ns: &str, acct: &str, secret: &str, server_time: u64) -> WebAccountEntry {
    match TfaTotp::from_input(acct, secret) {
        Ok(engine) => {
            let is_hotp = engine.is_hotp();
            let token = if is_hotp {
                engine.generate_current()
            } else {
                engine
                    .generate_at_time(server_time)
                    .unwrap_or_else(|_| engine.generate_current())
            };
            let ttl = if is_hotp {
                0
            } else {
                engine.ttl_at_time(server_time)
            };
            let period = if is_hotp { 0 } else { engine.step() };
            let next_token = if is_hotp {
                None
            } else {
                engine.generate_next_at_time(server_time).ok()
            };

            WebAccountEntry {
                namespace: ns.to_string(),
                account: acct.to_string(),
                account_type: engine.account_type().to_string(),
                token,
                next_token,
                ttl,
                period,
                digits: engine.digits(),
                algorithm: format_algorithm(engine.algorithm()),
                counter: engine.counter(),
                error: None,
            }
        }
        Err(e) => WebAccountEntry {
            namespace: ns.to_string(),
            account: acct.to_string(),
            account_type: "INVALID".to_string(),
            token: String::new(),
            next_token: None,
            ttl: 0,
            period: 0,
            digits: 0,
            algorithm: String::new(),
            counter: None,
            error: Some(format!("Invalid account entry: {e}")),
        },
    }
}

fn handle_request(
    req: HttpRequest,
    store: &dyn AccountStore,
    state: &mut ServerState,
) -> HttpResponse {
    let Some(host) = req.headers.get("host") else {
        return HttpResponse::error(403, "Forbidden", "missing host header");
    };
    if state.is_loopback {
        if !is_valid_host(host, state.actual_port) {
            return HttpResponse::error(403, "Forbidden", "invalid host header");
        }
    } else if !is_valid_remote_host(host) {
        return HttpResponse::error(403, "Forbidden", "invalid host header");
    }

    if let Some(origin) = req.headers.get("origin") {
        let valid_origin = if state.is_loopback {
            is_valid_origin(origin, state.actual_port)
        } else {
            is_valid_remote_origin(origin, host)
        };
        if !valid_origin {
            return HttpResponse::error(403, "Forbidden", "invalid origin header");
        }
    }

    if let Some(sec_fetch_site) = req.headers.get("sec-fetch-site") {
        if sec_fetch_site.trim().eq_ignore_ascii_case("cross-site") {
            return HttpResponse::error(403, "Forbidden", "cross-site request rejected");
        }
    }

    let Ok(url) = parse_request_url(&req.target) else {
        return HttpResponse::error(400, "Bad Request", "invalid request target");
    };
    let path = url.path();

    match path {
        "/" => {
            if req.method != "GET" {
                return HttpResponse::error(405, "Method Not Allowed", "method not allowed");
            }
            HttpResponse::new(
                200,
                "OK",
                "text/html; charset=utf-8",
                DASHBOARD_HTML.as_bytes(),
            )
        }
        "/api/health" => {
            if req.method != "GET" {
                return HttpResponse::error(405, "Method Not Allowed", "method not allowed");
            }
            HttpResponse::json(200, "OK", &serde_json::json!({ "status": "ok" }))
        }
        "/api/auth" => {
            if req.method != "POST" {
                return HttpResponse::error(405, "Method Not Allowed", "method not allowed");
            }
            let Ok(payload) = serde_json::from_slice::<AuthRequest>(&req.body) else {
                return HttpResponse::error(401, "Unauthorized", "unauthorized");
            };
            if !constant_time_eq(
                payload.token.trim().as_bytes(),
                state.bootstrap_token.as_bytes(),
            ) {
                return HttpResponse::error(401, "Unauthorized", "unauthorized");
            }

            let session_id = generate_random_hex_token();
            if state.sessions.len() >= MAX_SESSIONS {
                state.sessions.remove(0);
            }
            state.sessions.push(session_id.clone());

            let cookie =
                format!("{SESSION_COOKIE_NAME}={session_id}; HttpOnly; SameSite=Strict; Path=/");
            HttpResponse::json(200, "OK", &serde_json::json!({ "ok": true }))
                .with_header("Set-Cookie", cookie)
        }
        "/api/accounts" => {
            if req.method != "GET" {
                return HttpResponse::error(405, "Method Not Allowed", "method not allowed");
            }
            if !is_request_authenticated(&req, state) {
                return HttpResponse::error(401, "Unauthorized", "unauthorized");
            }

            let mut query_all: Option<bool> = None;
            let mut query_ns: Option<String> = None;
            for (k, v) in url.query_pairs() {
                match k.as_ref() {
                    "all" => {
                        let lower = v.trim().to_ascii_lowercase();
                        query_all = Some(lower == "1" || lower == "true");
                    }
                    "namespace" => {
                        let trimmed = v.trim();
                        if !trimmed.is_empty() {
                            query_ns = Some(namespace::normalize_namespace(trimmed));
                        }
                    }
                    _ => {}
                }
            }

            let (use_all, target_ns) = if let Some(ns) = query_ns {
                (false, ns)
            } else if let Some(all) = query_all {
                (all, state.config.initial_namespace.clone())
            } else {
                (
                    state.config.all_namespaces,
                    state.config.initial_namespace.clone(),
                )
            };

            let mut namespaces = match NamespaceStore::list_all_namespaces(store) {
                Ok(list) => list,
                Err(e) => {
                    return HttpResponse::error(
                        500,
                        "Internal Server Error",
                        &format!("failed to list namespaces: {e}"),
                    );
                }
            };
            if !namespaces.contains(&state.config.initial_namespace) {
                namespaces.push(state.config.initial_namespace.clone());
            }
            if !namespaces.contains(&namespace::DEFAULT_NAMESPACE.to_string()) {
                namespaces.push(namespace::DEFAULT_NAMESPACE.to_string());
            }
            namespaces.sort();

            let server_time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);

            let mut accounts = Vec::new();
            if use_all {
                let raw_keys = match store.list_accounts() {
                    Ok(keys) => keys,
                    Err(e) => {
                        return HttpResponse::error(
                            500,
                            "Internal Server Error",
                            &format!("failed to list accounts: {e}"),
                        );
                    }
                };
                let mut parsed: Vec<(String, String, String)> = raw_keys
                    .into_iter()
                    .map(|k| {
                        let (ns, acct) = namespace::parse_key(&k);
                        (ns, acct, k)
                    })
                    .collect();
                parsed.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));

                for (ns, acct, raw_key) in parsed {
                    match store.get_secret(&raw_key) {
                        Ok(secret) => {
                            accounts.push(build_account_entry(&ns, &acct, &secret, server_time));
                        }
                        Err(e) => accounts.push(WebAccountEntry {
                            namespace: ns,
                            account: acct,
                            account_type: "ERROR".to_string(),
                            token: String::new(),
                            next_token: None,
                            ttl: 0,
                            period: 0,
                            digits: 0,
                            algorithm: String::new(),
                            counter: None,
                            error: Some(format!("Failed to read account: {e}")),
                        }),
                    }
                }
            } else {
                let ns_store = NamespaceStore::new(store, &target_ns);
                let mut names = match ns_store.list_accounts() {
                    Ok(list) => list,
                    Err(e) => {
                        return HttpResponse::error(
                            500,
                            "Internal Server Error",
                            &format!("failed to list accounts: {e}"),
                        );
                    }
                };
                names.sort();

                for acct in names {
                    match ns_store.get_secret(&acct) {
                        Ok(secret) => {
                            accounts.push(build_account_entry(
                                &target_ns,
                                &acct,
                                &secret,
                                server_time,
                            ));
                        }
                        Err(e) => accounts.push(WebAccountEntry {
                            namespace: target_ns.clone(),
                            account: acct,
                            account_type: "ERROR".to_string(),
                            token: String::new(),
                            next_token: None,
                            ttl: 0,
                            period: 0,
                            digits: 0,
                            algorithm: String::new(),
                            counter: None,
                            error: Some(format!("Failed to read account: {e}")),
                        }),
                    }
                }
            }

            let resp = WebAccountsResponse {
                version: state.config.version.clone(),
                server_time,
                active_namespace: target_ns,
                all_namespaces: use_all,
                namespaces,
                accounts,
            };
            HttpResponse::json(200, "OK", &resp)
        }
        "/api/qr" => {
            if req.method != "GET" {
                return HttpResponse::error(405, "Method Not Allowed", "method not allowed");
            }
            if !is_request_authenticated(&req, state) {
                return HttpResponse::error(401, "Unauthorized", "unauthorized");
            }

            let mut ns = namespace::DEFAULT_NAMESPACE.to_string();
            let mut account: Option<String> = None;
            for (k, v) in url.query_pairs() {
                match k.as_ref() {
                    "namespace" => {
                        let trimmed = v.trim();
                        if !trimmed.is_empty() {
                            ns = namespace::normalize_namespace(trimmed);
                        }
                    }
                    "account" => {
                        let trimmed = v.trim();
                        if !trimmed.is_empty() {
                            account = Some(trimmed.to_string());
                        }
                    }
                    _ => {}
                }
            }

            let Some(acct) = account else {
                return HttpResponse::error(400, "Bad Request", "missing account parameter");
            };

            let ns_store = NamespaceStore::new(store, &ns);
            let secret = match ns_store.get_secret(&acct) {
                Ok(s) => s,
                Err(_) => return HttpResponse::error(404, "Not Found", "account not found"),
            };

            let engine = match TfaTotp::from_input(&acct, &secret) {
                Ok(e) => e,
                Err(e) => {
                    return HttpResponse::error(
                        500,
                        "Internal Server Error",
                        &format!("invalid account secret: {e}"),
                    );
                }
            };
            let otpauth_url = match engine.to_url() {
                Ok(u) => u,
                Err(e) => {
                    return HttpResponse::error(
                        500,
                        "Internal Server Error",
                        &format!("failed to build otpauth URL: {e}"),
                    );
                }
            };
            let svg = match qr::render_svg_qr(&otpauth_url) {
                Ok(s) => s,
                Err(e) => {
                    return HttpResponse::error(
                        500,
                        "Internal Server Error",
                        &format!("failed to render QR SVG: {e}"),
                    );
                }
            };

            HttpResponse::new(200, "OK", "image/svg+xml; charset=utf-8", svg.into_bytes())
        }
        _ => HttpResponse::error(404, "Not Found", "not found"),
    }
}

fn read_http_request(stream: &mut TcpStream) -> std::result::Result<HttpRequest, HttpResponse> {
    let cloned = stream
        .try_clone()
        .map_err(|_| HttpResponse::error(500, "Internal Server Error", "connection error"))?;
    let mut reader = BufReader::new(cloned);

    let mut request_line = String::new();
    let mut total_header_bytes = 0usize;

    let read = reader
        .read_line(&mut request_line)
        .map_err(|_| HttpResponse::error(400, "Bad Request", "failed to read request line"))?;
    if read == 0 {
        return Err(HttpResponse::error(400, "Bad Request", "empty request"));
    }
    total_header_bytes += read;
    if total_header_bytes > MAX_HEADER_BYTES {
        return Err(HttpResponse::error(
            431,
            "Request Header Fields Too Large",
            "headers too large",
        ));
    }

    let mut parts = request_line
        .trim_end_matches(['\r', '\n'])
        .split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(HttpResponse::error(
            400,
            "Bad Request",
            "malformed request line",
        ));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(HttpResponse::error(
            505,
            "HTTP Version Not Supported",
            "unsupported HTTP version",
        ));
    }

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|_| HttpResponse::error(400, "Bad Request", "failed to read headers"))?;
        if n == 0 {
            break;
        }
        total_header_bytes += n;
        if total_header_bytes > MAX_HEADER_BYTES {
            return Err(HttpResponse::error(
                431,
                "Request Header Fields Too Large",
                "headers too large",
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        let Some((name, value)) = trimmed.split_once(':') else {
            return Err(HttpResponse::error(
                400,
                "Bad Request",
                "malformed header line",
            ));
        };
        let key = name.trim().to_ascii_lowercase();
        let val = value.trim().to_string();
        headers
            .entry(key)
            .and_modify(|existing: &mut String| {
                existing.push_str(", ");
                existing.push_str(&val);
            })
            .or_insert(val);
    }

    let content_length = match headers.get("content-length") {
        Some(raw) => {
            let parsed = raw
                .parse::<usize>()
                .map_err(|_| HttpResponse::error(400, "Bad Request", "invalid content-length"))?;
            if parsed > MAX_BODY_BYTES {
                return Err(HttpResponse::error(
                    413,
                    "Payload Too Large",
                    "request body too large",
                ));
            }
            parsed
        }
        None => 0,
    };

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|_| HttpResponse::error(400, "Bad Request", "incomplete request body"))?;
    }

    Ok(HttpRequest {
        method: method.to_ascii_uppercase(),
        target: target.to_string(),
        headers,
        body,
    })
}

fn resolve_hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "<host>".to_string())
}

/// Start the read-only web dashboard and block until interrupted.
pub fn serve_web_dashboard(
    store: &dyn AccountStore,
    config: WebServerConfig,
    out: &mut dyn Write,
) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    serve_web_dashboard_until(store, config, out, stop, |_, _| {})
}

/// Start the read-only web dashboard until `stop` is set to `true`.
pub fn serve_web_dashboard_until<F>(
    store: &dyn AccountStore,
    config: WebServerConfig,
    out: &mut dyn Write,
    stop: Arc<AtomicBool>,
    on_ready: F,
) -> Result<()>
where
    F: FnOnce(SocketAddr, String),
{
    let host_arg = config.host.trim();
    let listener = if let Ok(ip) = host_arg.parse::<std::net::IpAddr>() {
        let bind_addr = SocketAddr::new(ip, config.port);
        TcpListener::bind(bind_addr)
            .with_context(|| format!("Failed to bind web dashboard on {bind_addr}"))?
    } else {
        TcpListener::bind((host_arg, config.port)).with_context(|| {
            format!("Failed to bind web dashboard on {host_arg}:{}", config.port)
        })?
    };
    let actual_addr = listener.local_addr()?;
    let actual_port = actual_addr.port();
    let is_loopback = actual_addr.ip().is_loopback();
    let is_unspecified = actual_addr.ip().is_unspecified();
    listener.set_nonblocking(true)?;

    let bootstrap_token = generate_random_hex_token();
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".to_string());
    let host = resolve_hostname();
    let version = config.version.trim_start_matches('v');

    writeln!(out, "tfa web dashboard v{version}")?;
    if is_loopback {
        writeln!(
            out,
            "Local:   http://localhost:{actual_port}/#t={bootstrap_token}"
        )?;
        writeln!(
            out,
            "SSH:     ssh -L {actual_port}:localhost:{actual_port} {user}@{host}"
        )?;
    } else {
        writeln!(
            out,
            "WARNING: Bound to {actual_addr} over unencrypted HTTP. Use only on a trusted network, VPN, or behind a TLS reverse proxy."
        )?;
        if is_unspecified {
            writeln!(
                out,
                "Local:   http://localhost:{actual_port}/#t={bootstrap_token}"
            )?;
            writeln!(
                out,
                "Remote:  http://{host}:{actual_port}/#t={bootstrap_token}"
            )?;
        } else {
            let bound_host = match actual_addr.ip() {
                std::net::IpAddr::V4(v4) => v4.to_string(),
                std::net::IpAddr::V6(v6) => format!("[{v6}]"),
            };
            writeln!(
                out,
                "Remote:  http://{bound_host}:{actual_port}/#t={bootstrap_token}"
            )?;
        }
    }
    writeln!(out, "Press Ctrl+C to stop.")?;
    out.flush()?;

    let mut state = ServerState {
        actual_port,
        is_loopback,
        bootstrap_token: bootstrap_token.clone(),
        sessions: Vec::new(),
        config: WebServerConfig {
            initial_namespace: namespace::normalize_namespace(&config.initial_namespace),
            ..config
        },
    };

    on_ready(actual_addr, bootstrap_token);

    let (req_tx, req_rx) = mpsc::sync_channel::<(HttpRequest, mpsc::SyncSender<HttpResponse>)>(64);
    let active_conns = Arc::new(AtomicUsize::new(0));
    let accept_stop = Arc::clone(&stop);

    let accept_handle = thread::spawn(move || {
        while !accept_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _peer)) => {
                    // macOS/BSD inherit O_NONBLOCK from the listener; reset so IO_TIMEOUT governs reads/writes.
                    let _ = stream.set_nonblocking(false);
                    let prev = active_conns.fetch_add(1, Ordering::AcqRel);
                    if prev >= MAX_CONNECTIONS {
                        active_conns.fetch_sub(1, Ordering::AcqRel);
                        let _ = HttpResponse::error(
                            503,
                            "Service Unavailable",
                            "too many concurrent connections",
                        )
                        .write_to(&mut stream);
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                        continue;
                    }

                    let guard = ConnectionGuard(Arc::clone(&active_conns));
                    let tx = req_tx.clone();
                    thread::spawn(move || {
                        let _guard = guard;
                        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

                        let response = match read_http_request(&mut stream) {
                            Ok(req) => {
                                let (resp_tx, resp_rx) = mpsc::sync_channel(1);
                                if tx.send((req, resp_tx)).is_err() {
                                    HttpResponse::error(
                                        503,
                                        "Service Unavailable",
                                        "server shutting down",
                                    )
                                } else {
                                    resp_rx.recv_timeout(IO_TIMEOUT).unwrap_or_else(|_| {
                                        HttpResponse::error(
                                            504,
                                            "Gateway Timeout",
                                            "request timed out",
                                        )
                                    })
                                }
                            }
                            Err(err_resp) => err_resp,
                        };
                        let _ = response.write_to(&mut stream);
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    if accept_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    });

    while !stop.load(Ordering::Relaxed) {
        match req_rx.recv_timeout(Duration::from_millis(50)) {
            Ok((req, resp_tx)) => {
                let resp = handle_request(req, store, &mut state);
                let _ = resp_tx.send(resp);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(req_rx);
    let _ = accept_handle.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Commands};
    use crate::storage::MemoryStore;

    struct RawResponse {
        status: u16,
        headers: HashMap<String, String>,
        body: String,
    }

    fn send_http(addr: SocketAddr, request: &str) -> RawResponse {
        let mut stream = TcpStream::connect(addr).expect("connect to test server");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        stream.flush().unwrap();

        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).unwrap();
        let text = String::from_utf8(buf).expect("valid utf8 response");
        let (head, body) = text.split_once("\r\n\r\n").expect("HTTP header separator");
        let mut lines = head.lines();
        let status_line = lines.next().expect("status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("numeric status");

        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        RawResponse {
            status,
            headers,
            body: body.to_string(),
        }
    }

    fn with_test_server<F>(store: MemoryStore, config: WebServerConfig, f: F)
    where
        F: FnOnce(SocketAddr, String, String),
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (banner_tx, banner_rx) = mpsc::sync_channel(1);

        let handle = thread::spawn(move || {
            let mut out = Vec::new();
            serve_web_dashboard_until(&store, config, &mut out, stop_clone, |addr, token| {
                let _ = ready_tx.send((addr, token));
            })
            .expect("server runs cleanly");
            let _ = banner_tx.send(String::from_utf8(out).unwrap());
        });

        let (addr, token) = ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            f(addr, token, format!("localhost:{}", addr.port()));
        }));

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("server thread joined");
        let _ = banner_rx.recv();

        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }

    fn sample_store() -> MemoryStore {
        let store = MemoryStore::new();
        store.set_secret("github", "JBSWY3DPEHPK3PXP").unwrap();
        store
            .set_secret("work:aws", "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ")
            .unwrap();
        store
            .set_secret(
                "personal:steam app",
                "otpauth://totp/Steam:user?secret=JBSWY3DPEHPK3PXP&encoder=steam",
            )
            .unwrap();
        store
            .set_secret(
                "work:hotp_key",
                "otpauth://hotp/Work:token?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&counter=7",
            )
            .unwrap();
        store
    }

    #[test]
    fn test_web_cli_parsing_and_aliases() {
        for alias in ["web", "dashboard", "dash", "hub", "serve", "ui"] {
            let cli = Cli::try_parse_from(["tfa", alias]).unwrap();
            match cli.command {
                Some(Commands::Web { host, port }) => {
                    assert_eq!(host, None);
                    assert_eq!(port, None);
                }
                _ => panic!("Expected Web command for alias {alias}"),
            }
        }

        let cli_port = Cli::try_parse_from(["tfa", "-n", "work", "web", "--port", "5050"]).unwrap();
        assert_eq!(cli_port.namespace.as_deref(), Some("work"));
        match cli_port.command {
            Some(Commands::Web { host, port }) => {
                assert_eq!(host, None);
                assert_eq!(port, Some(5050));
            }
            _ => panic!("Expected Web command"),
        }

        let cli_host = Cli::try_parse_from(["tfa", "web", "--host", "0.0.0.0"]).unwrap();
        match cli_host.command {
            Some(Commands::Web { host, port }) => {
                assert_eq!(host.as_deref(), Some("0.0.0.0"));
                assert_eq!(port, None);
            }
            _ => panic!("Expected Web command"),
        }

        let cli_bind = Cli::try_parse_from(["tfa", "web", "--bind", "0.0.0.0"]).unwrap();
        match cli_bind.command {
            Some(Commands::Web { host, port }) => {
                assert_eq!(host.as_deref(), Some("0.0.0.0"));
                assert_eq!(port, None);
            }
            _ => panic!("Expected Web command"),
        }

        let cli_short_host =
            Cli::try_parse_from(["tfa", "web", "-H", "192.168.1.10", "-p", "8080"]).unwrap();
        match cli_short_host.command {
            Some(Commands::Web { host, port }) => {
                assert_eq!(host.as_deref(), Some("192.168.1.10"));
                assert_eq!(port, Some(8080));
            }
            _ => panic!("Expected Web command"),
        }

        let cli_short = Cli::try_parse_from(["tfa", "-A", "web", "-p", "0"]).unwrap();
        assert!(cli_short.all_namespaces);
        match cli_short.command {
            Some(Commands::Web { host, port }) => {
                assert_eq!(host, None);
                assert_eq!(port, Some(0));
            }
            _ => panic!("Expected Web command"),
        }
    }

    #[test]
    fn test_web_banner_and_index_security_headers() {
        let store = MemoryStore::new();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let mut out = Vec::new();

        let cfg = WebServerConfig {
            port: 0,
            initial_namespace: "default".to_string(),
            all_namespaces: false,
            version: "0.1.18".to_string(),
            ..Default::default()
        };

        let server_handle = thread::spawn(move || {
            serve_web_dashboard_until(&store, cfg, &mut out, stop_clone, |addr, token| {
                let _ = ready_tx.send((addr, token));
            })
            .unwrap();
            String::from_utf8(out).unwrap()
        });

        let (addr, token) = ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let host = format!("localhost:{}", addr.port());
        let resp = send_http(addr, &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"));
        assert_eq!(resp.status, 200);
        assert!(resp
            .headers
            .get("content-type")
            .unwrap()
            .contains("text/html"));
        assert_eq!(
            resp.headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert_eq!(
            resp.headers
                .get("x-content-type-options")
                .map(String::as_str),
            Some("nosniff")
        );
        assert_eq!(
            resp.headers.get("x-frame-options").map(String::as_str),
            Some("DENY")
        );
        assert!(resp.headers.contains_key("content-security-policy"));
        assert!(resp.body.contains("--base: #1e1e2e"));

        let health = send_http(
            addr,
            &format!("GET /api/health HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        );
        assert_eq!(health.status, 200);
        assert!(health.body.contains("\"status\":\"ok\""));

        stop.store(true, Ordering::Relaxed);
        let banner = server_handle.join().unwrap();
        assert!(banner.contains(&format!("http://localhost:{}/#t={token}", addr.port())));
        assert!(banner.contains(&format!("ssh -L {}:localhost:{}", addr.port(), addr.port())));
    }

    #[test]
    fn test_web_host_origin_and_fetch_site_validation() {
        let cfg = WebServerConfig {
            port: 0,
            ..Default::default()
        };
        with_test_server(sample_store(), cfg, |addr, _token, host| {
            let port = addr.port();
            let bad_host = send_http(
                addr,
                &format!("GET / HTTP/1.1\r\nHost: evil.com:{port}\r\n\r\n"),
            );
            assert_eq!(bad_host.status, 403);

            let wrong_port = send_http(
                addr,
                &format!("GET / HTTP/1.1\r\nHost: localhost:{}\r\n\r\n", port + 1),
            );
            assert_eq!(wrong_port.status, 403);

            let bad_origin = send_http(
                addr,
                &format!("GET / HTTP/1.1\r\nHost: {host}\r\nOrigin: http://evil.com\r\n\r\n"),
            );
            assert_eq!(bad_origin.status, 403);

            let null_origin = send_http(
                addr,
                &format!("GET / HTTP/1.1\r\nHost: {host}\r\nOrigin: null\r\n\r\n"),
            );
            assert_eq!(null_origin.status, 403);

            let bad_site = send_http(
                addr,
                &format!("GET / HTTP/1.1\r\nHost: {host}\r\nSec-Fetch-Site: cross-site\r\n\r\n"),
            );
            assert_eq!(bad_site.status, 403);

            let ok_origin = send_http(
                addr,
                &format!(
                    "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\r\n"
                ),
            );
            assert_eq!(ok_origin.status, 200);
        });
    }

    #[test]
    fn test_web_auth_accounts_namespaces_and_qr() {
        let cfg = WebServerConfig {
            port: 0,
            initial_namespace: "default".to_string(),
            all_namespaces: false,
            version: "0.1.18".to_string(),
            ..Default::default()
        };
        with_test_server(sample_store(), cfg, |addr, token, host| {
            // Unauthenticated access rejected
            let unauth_accts = send_http(
                addr,
                &format!("GET /api/accounts HTTP/1.1\r\nHost: {host}\r\n\r\n"),
            );
            assert_eq!(unauth_accts.status, 401);

            let unauth_qr = send_http(
                addr,
                &format!(
                    "GET /api/qr?namespace=default&account=github HTTP/1.1\r\nHost: {host}\r\n\r\n"
                ),
            );
            assert_eq!(unauth_qr.status, 401);

            // Wrong token rejected
            let bad_body = r#"{"token":"wrong"}"#;
            let bad_auth = send_http(
                addr,
                &format!(
                    "POST /api/auth HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{bad_body}",
                    bad_body.len()
                ),
            );
            assert_eq!(bad_auth.status, 401);

            // Valid token issues HttpOnly SameSite=Strict cookie
            let ok_body = format!(r#"{{"token":"{token}"}}"#);
            let ok_auth = send_http(
                addr,
                &format!(
                    "POST /api/auth HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{ok_body}",
                    ok_body.len()
                ),
            );
            assert_eq!(ok_auth.status, 200);
            let set_cookie = ok_auth.headers.get("set-cookie").unwrap();
            assert!(set_cookie.starts_with("tfa_session="));
            assert!(set_cookie.contains("HttpOnly"));
            assert!(set_cookie.contains("SameSite=Strict"));
            assert!(set_cookie.contains("Path=/"));
            let cookie_pair = set_cookie.split(';').next().unwrap();

            // Default namespace via cookie
            let accts_resp = send_http(
                addr,
                &format!(
                    "GET /api/accounts HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie_pair}\r\n\r\n"
                ),
            );
            assert_eq!(accts_resp.status, 200);
            assert!(!accts_resp.body.contains("JBSWY3DPEHPK3PXP"));
            assert!(!accts_resp.body.contains("otpauth://"));
            let parsed: WebAccountsResponse = serde_json::from_str(&accts_resp.body).unwrap();
            assert_eq!(parsed.active_namespace, "default");
            assert!(!parsed.all_namespaces);
            assert_eq!(parsed.namespaces, vec!["default", "personal", "work"]);
            assert_eq!(parsed.accounts.len(), 1);
            assert_eq!(parsed.accounts[0].account, "github");
            assert_eq!(parsed.accounts[0].token.len(), 6);

            // All namespaces via Bearer token
            let all_resp = send_http(
                addr,
                &format!(
                    "GET /api/accounts?all=1 HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            );
            assert_eq!(all_resp.status, 200);
            assert!(!all_resp.body.contains("JBSWY3DPEHPK3PXP"));
            assert!(!all_resp.body.contains("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"));
            let all_parsed: WebAccountsResponse = serde_json::from_str(&all_resp.body).unwrap();
            assert!(all_parsed.all_namespaces);
            assert_eq!(all_parsed.accounts.len(), 4);
            assert!(all_parsed.accounts.iter().any(|a| a.account == "hotp_key"
                && a.account_type == "HOTP"
                && a.counter == Some(7)));
            assert!(all_parsed
                .accounts
                .iter()
                .any(|a| a.account == "steam app" && a.token.len() == 5));

            // Specific namespace filter
            let work_resp = send_http(
                addr,
                &format!(
                    "GET /api/accounts?namespace=work HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie_pair}\r\n\r\n"
                ),
            );
            assert_eq!(work_resp.status, 200);
            let work_parsed: WebAccountsResponse = serde_json::from_str(&work_resp.body).unwrap();
            assert_eq!(work_parsed.active_namespace, "work");
            assert_eq!(work_parsed.accounts.len(), 2);

            // QR SVG for URL-encoded account with space
            let qr_resp = send_http(
                addr,
                &format!(
                    "GET /api/qr?namespace=personal&account=steam%20app HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie_pair}\r\n\r\n"
                ),
            );
            assert_eq!(qr_resp.status, 200);
            assert!(qr_resp
                .headers
                .get("content-type")
                .unwrap()
                .contains("image/svg+xml"));
            assert!(qr_resp.body.contains("<svg"));
            assert!(qr_resp.body.contains("<path"));

            // QR error cases
            let qr_missing = send_http(
                addr,
                &format!("GET /api/qr?namespace=default HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie_pair}\r\n\r\n"),
            );
            assert_eq!(qr_missing.status, 400);

            let qr_not_found = send_http(
                addr,
                &format!(
                    "GET /api/qr?namespace=default&account=nope HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie_pair}\r\n\r\n"
                ),
            );
            assert_eq!(qr_not_found.status, 404);

            // Method / route errors
            let bad_method = send_http(
                addr,
                &format!(
                    "POST /api/accounts HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie_pair}\r\n\r\n"
                ),
            );
            assert_eq!(bad_method.status, 405);

            let not_found = send_http(
                addr,
                &format!("GET /does-not-exist HTTP/1.1\r\nHost: {host}\r\n\r\n"),
            );
            assert_eq!(not_found.status, 404);
        });
    }

    #[test]
    fn test_resolve_hostname_is_clean() {
        let hostname = resolve_hostname();
        assert!(!hostname.is_empty());
        assert!(!hostname.chars().any(char::is_whitespace));
    }

    #[test]
    fn test_web_non_loopback_bind_and_origin_validation() {
        let store = MemoryStore::new();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let mut out = Vec::new();

        let cfg = WebServerConfig {
            host: "0.0.0.0".to_string(),
            port: 0,
            initial_namespace: "default".to_string(),
            all_namespaces: false,
            version: "0.1.18".to_string(),
        };

        let server_handle = thread::spawn(move || {
            serve_web_dashboard_until(&store, cfg, &mut out, stop_clone, |addr, token| {
                let _ = ready_tx.send((addr, token));
            })
            .unwrap();
            String::from_utf8(out).unwrap()
        });

        let (addr, token) = ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let port = addr.port();
        // Connect over loopback rather than 0.0.0.0 for cross-platform safety
        let connect_addr = SocketAddr::from(([127, 0, 0, 1], port));

        let ok_lan = send_http(
            connect_addr,
            &format!(
                "GET /api/health HTTP/1.1\r\nHost: 192.168.1.50:{port}\r\nOrigin: http://192.168.1.50:{port}\r\n\r\n"
            ),
        );
        assert_eq!(ok_lan.status, 200);

        let ok_proxy = send_http(
            connect_addr,
            "GET /api/health HTTP/1.1\r\nHost: tfa.example.com\r\nOrigin: https://tfa.example.com\r\n\r\n",
        );
        assert_eq!(ok_proxy.status, 200);

        let bad_origin = send_http(
            connect_addr,
            &format!(
                "GET /api/health HTTP/1.1\r\nHost: 192.168.1.50:{port}\r\nOrigin: http://evil.com\r\n\r\n"
            ),
        );
        assert_eq!(bad_origin.status, 403);

        let null_origin = send_http(
            connect_addr,
            &format!(
                "GET /api/health HTTP/1.1\r\nHost: 192.168.1.50:{port}\r\nOrigin: null\r\n\r\n"
            ),
        );
        assert_eq!(null_origin.status, 403);

        let bad_site = send_http(
            connect_addr,
            &format!(
                "GET /api/health HTTP/1.1\r\nHost: 192.168.1.50:{port}\r\nSec-Fetch-Site: cross-site\r\n\r\n"
            ),
        );
        assert_eq!(bad_site.status, 403);

        stop.store(true, Ordering::Relaxed);
        let banner = server_handle.join().unwrap();
        assert!(banner.contains("WARNING:"));
        assert!(banner.contains(&format!("Local:   http://localhost:{port}/#t={token}")));
        assert!(banner.contains("Remote:  http://"));
        assert!(banner.contains(&format!(":{port}/#t={token}")));
    }

    #[test]
    fn test_web_delayed_and_chunked_request_succeeds() {
        let cfg = WebServerConfig {
            port: 0,
            ..Default::default()
        };
        with_test_server(sample_store(), cfg, |addr, _token, host| {
            let mut stream = TcpStream::connect(addr).expect("connect to test server");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();

            thread::sleep(Duration::from_millis(40));
            stream.write_all(b"GET /api/health HTTP/1.1\r\n").unwrap();
            stream.flush().unwrap();

            thread::sleep(Duration::from_millis(20));
            stream
                .write_all(format!("Host: {host}\r\n\r\n").as_bytes())
                .unwrap();
            stream.flush().unwrap();

            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).unwrap();
            let text = String::from_utf8(buf).expect("valid utf8 response");
            assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
            assert!(text.contains("\"status\":\"ok\""));
        });
    }
}
