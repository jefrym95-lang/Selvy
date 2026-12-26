use axum::{
    extract::{FromRef, FromRequestParts},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Redirect, Response},
};
use axum_extra::extract::CookieJar;
use selvy_domain::User;
use selvy_infra::AuthRepo;
use sqlx::SqlitePool;
use std::sync::Arc;

use crate::security::LoginRateLimiter;

pub const SESSION_COOKIE_NAME: &str = "selvy_session";

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub rate_limiter: Arc<LoginRateLimiter>,
}

impl FromRef<AppState> for SqlitePool {
    fn from_ref(state: &AppState) -> Self {
        state.pool.clone()
    }
}

/// Extractor that requires an authenticated user; redirects browser requests to `/login`.
pub struct AuthUser(pub User);

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        if let Some(cookie) = jar.get(SESSION_COOKIE_NAME)
            && let Ok(Some(user)) = AuthRepo::get_user_by_session(&state.pool, cookie.value()).await
        {
            return Ok(AuthUser(user));
        }
        let accepts_json = parts
            .headers
            .get("accept")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.contains("application/json"))
            .unwrap_or(false)
            || parts.uri.path().starts_with("/api/");

        if accepts_json {
            Err((StatusCode::UNAUTHORIZED, "Unauthorized").into_response())
        } else {
            Err(Redirect::to("/login").into_response())
        }
    }
}
