use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use rand::RngCore;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

pub const CSRF_COOKIE_NAME: &str = "app_csrf";
pub const CSRF_HEADER_NAME: &str = "x-csrf-token";

pub fn is_cookie_secure() -> bool {
    std::env::var("SELVY_COOKIE_SECURE")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

/// Sliding-window in-memory rate limiter for `/login` (per IP and per username).
pub struct LoginRateLimiter {
    window: Duration,
    max_attempts: usize,
    attempts: Mutex<HashMap<String, Vec<Instant>>>,
}

impl Default for LoginRateLimiter {
    fn default() -> Self {
        Self {
            window: Duration::from_secs(300),
            max_attempts: 8,
            attempts: Mutex::new(HashMap::new()),
        }
    }
}

impl LoginRateLimiter {
    pub fn check(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(times) = map.get_mut(key) else {
            return Ok(());
        };
        times.retain(|t| now.duration_since(*t) < self.window);
        if times.len() >= self.max_attempts {
            let oldest = times.first().copied().unwrap_or(now);
            let wait = self
                .window
                .saturating_sub(now.duration_since(oldest))
                .as_secs()
                .max(1);
            return Err(wait);
        }
        Ok(())
    }

    pub fn record_failure(&self, key: &str) {
        let now = Instant::now();
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() > 2000 {
            map.retain(|_, v| {
                v.retain(|t| now.duration_since(*t) < self.window);
                !v.is_empty()
            });
        }
        let entry = map.entry(key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < self.window);
        entry.push(now);
    }

    pub fn reset(&self, key: &str) {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(key);
    }
}

fn generate_csrf_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_form_csrf(body: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(body).ok()?;
    for pair in s.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k == "csrf_token" {
            return Some(v.replace('+', " "));
        }
    }
    None
}

/// Double-submit cookie CSRF protection for all cookie-authenticated unsafe requests.
pub async fn csrf_middleware(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let jar = CookieJar::from_headers(req.headers());
    let existing_cookie = jar
        .get(CSRF_COOKIE_NAME)
        .map(|c| c.value().to_string())
        .filter(|v| v.len() >= 32 && v.bytes().all(|b| b.is_ascii_hexdigit()));

    if matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        let mut res = next.run(req).await;
        if existing_cookie.is_none() {
            let token = generate_csrf_token();
            let mut cookie = Cookie::new(CSRF_COOKIE_NAME, token);
            cookie.set_path("/");
            cookie.set_http_only(false); // Readable by same-origin form/fetch helper
            cookie.set_same_site(SameSite::Lax);
            cookie.set_secure(is_cookie_secure());
            if let Ok(val) = HeaderValue::from_str(&cookie.encoded().to_string()) {
                res.headers_mut().append(header::SET_COOKIE, val);
            }
        }
        return res;
    }

    // Unsafe method (POST/PUT/PATCH/DELETE): require matching CSRF token
    let Some(cookie_token) = existing_cookie else {
        return (
            StatusCode::FORBIDDEN,
            "Token keamanan (CSRF) tidak ditemukan. Silakan muat ulang halaman.",
        )
            .into_response();
    };

    let header_token = req
        .headers()
        .get(CSRF_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .map(ToString::to_string);

    if let Some(tok) = header_token {
        if constant_time_eq(cookie_token.as_bytes(), tok.as_bytes()) {
            return next.run(req).await;
        }
        return (
            StatusCode::FORBIDDEN,
            "Token keamanan (CSRF) tidak valid. Silakan muat ulang halaman.",
        )
            .into_response();
    }

    let is_urlencoded = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| {
            ct.to_ascii_lowercase()
                .starts_with("application/x-www-form-urlencoded")
        })
        .unwrap_or(false);

    if !is_urlencoded {
        return (
            StatusCode::FORBIDDEN,
            "Header X-CSRF-Token wajib disertakan untuk permintaan ini.",
        )
            .into_response();
    }

    let (parts, body) = req.into_parts();
    let Ok(bytes) = to_bytes(body, 512 * 1024).await else {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Ukuran form melebihi batas yang diizinkan.",
        )
            .into_response();
    };

    let Some(form_token) = extract_form_csrf(&bytes) else {
        return (
            StatusCode::FORBIDDEN,
            "Token keamanan (CSRF) tidak disertakan pada form. Silakan muat ulang halaman.",
        )
            .into_response();
    };

    if !constant_time_eq(cookie_token.as_bytes(), form_token.as_bytes()) {
        return (
            StatusCode::FORBIDDEN,
            "Token keamanan (CSRF) tidak valid. Silakan muat ulang halaman.",
        )
            .into_response();
    }

    let rebuilt = Request::from_parts(parts, Body::from(bytes));
    next.run(rebuilt).await
}

/// Defense-in-depth HTTP security headers for all responses.
pub async fn security_headers_middleware(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    headers.insert(
        header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("geolocation=(), microphone=(), camera=()"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; font-src 'self' https://fonts.gstatic.com data:; img-src 'self' data:; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
        ),
    );
    if is_cookie_secure() {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    res
}
