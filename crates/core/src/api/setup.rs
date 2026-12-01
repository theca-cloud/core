//! The first-run setup. A fresh instance (no admin) only serves this; the
//! setup token, printed in the logs at startup, protects it unless
//! `SETUP_OPEN` is set.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use theca_common::api;

use super::AppState;
use super::auth::{ClientIp, UserAgent, set_session_cookie};
use super::error::{ApiJson, HttpError};
use crate::auth::hash_password;
use crate::db;
use crate::db::setup::SetupError;

/// Whether the instance still has to be set up, and the token it needs.
#[derive(Debug)]
pub struct SetupState {
    pending: AtomicBool,
    /// `None`: open setup (`SETUP_OPEN`), or already set up.
    token: Option<String>,
}

impl SetupState {
    pub fn done() -> Arc<Self> {
        Arc::new(Self {
            pending: AtomicBool::new(false),
            token: None,
        })
    }

    pub fn pending(token: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            pending: AtomicBool::new(true),
            token,
        })
    }

    pub fn is_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    fn accepts(&self, token: Option<&str>) -> bool {
        match &self.token {
            None => true,
            Some(expected) => token.is_some_and(|t| subtle_eq(t.as_bytes(), expected.as_bytes())),
        }
    }
}

/// Constant-time comparison (the token is a secret).
fn subtle_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A new setup token: 128 bits, hex.
pub fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("system randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Middleware: a fresh instance only serves the setup.
pub async fn require_setup(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if state.setup.is_pending() {
        return HttpError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "setup_required",
            "this instance isn't set up yet: see the setup URL in the server's logs",
        )
        .into_response();
    }
    next.run(request).await
}

/// Whether the instance still has to be set up.
#[utoipa::path(get, path = "/api/v1/setup", responses((status = 200, body = api::SetupStatus)))]
pub async fn status(State(state): State<AppState>) -> Json<api::SetupStatus> {
    let required = state.setup.is_pending();
    Json(api::SetupStatus {
        required,
        token_required: required && state.setup.token.is_some(),
    })
}

/// Test a storage during the setup, before submitting it (the setup probes it
/// again): write, read back, delete a small object. The setup's token, its rate
/// limit, and only while the instance isn't set up. A failed test is an answer.
#[utoipa::path(post, path = "/api/v1/setup/storage-test", operation_id = "setup_storage_test", request_body = api::StorageBackend, responses(
    (status = 200, body = api::ConnectionTest),
    (status = 401, description = "`invalid_setup_token`", body = api::ApiError),
    (status = 409, description = "`already_set_up`", body = api::ApiError),
    (status = 429, description = "`rate_limited`", body = api::ApiError),
))]
pub async fn storage_test(
    State(state): State<AppState>,
    headers: HeaderMap,
    ip: ClientIp,
    ApiJson(backend): ApiJson<api::StorageBackend>,
) -> Result<Json<api::ConnectionTest>, HttpError> {
    guard(&state, &headers, &ip)?;
    Ok(super::admin::storage_probe(&backend).await)
}

/// The setup's rate limit, then: not set up yet, the right token.
fn guard(state: &AppState, headers: &HeaderMap, ip: &ClientIp) -> Result<(), HttpError> {
    if let Some(ip) = ip.0 {
        let settings = state.settings.get();
        state
            .limits
            .hit(&settings, crate::limits::Limit::SetupIp, &ip.to_string())
            .map_err(HttpError::too_many)?;
    }
    if !state.setup.is_pending() {
        return Err(HttpError::conflict(
            "already_set_up",
            "this instance is already set up",
        ));
    }
    let token = headers
        .get("x-theca-setup-token")
        .and_then(|v| v.to_str().ok());
    if !state.setup.accepts(token) {
        tracing::warn!(anomaly = "setup_token_invalid", ip = ?ip.0, "setup with a wrong token");
        return Err(HttpError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_setup_token",
            "wrong or missing setup token (see the server's logs)",
        ));
    }
    Ok(())
}

/// Set up a fresh instance, once: the admin (logged in by the answer), the
/// first organization, and the storages, each tested first (write, read back,
/// delete). The token goes in `X-Theca-Setup-Token`.
#[utoipa::path(post, path = "/api/v1/setup", request_body = api::Setup, responses(
    (status = 200, body = api::Me),
    (status = 400, description = "`invalid_setup`, `storage_unusable`", body = api::ApiError),
    (status = 401, description = "`invalid_setup_token`", body = api::ApiError),
    (status = 409, description = "`already_set_up`, `storage_name_taken`", body = api::ApiError),
))]
pub async fn run(
    State(state): State<AppState>,
    headers: HeaderMap,
    ip: ClientIp,
    agent: UserAgent,
    ApiJson(req): ApiJson<api::Setup>,
) -> Result<(HeaderMap, Json<api::Me>), HttpError> {
    guard(&state, &headers, &ip)?;
    let already = || HttpError::conflict("already_set_up", "this instance is already set up");

    let invalid = |message: &str| HttpError::bad_request("invalid_setup", message.to_owned());
    if !req.admin_email.contains('@') {
        return Err(invalid("the admin's email is invalid"));
    }
    super::accounts::check_password(&state, &req.admin_password, &req.admin_email)?;
    if req.organization.trim().is_empty() {
        return Err(invalid("the organization needs a name"));
    }
    if req.storages.is_empty() || req.storages.iter().any(|s| s.name.trim().is_empty()) {
        return Err(invalid("at least one storage, each with a name"));
    }

    let mut storages = Vec::new();
    for storage in &req.storages {
        let (implementation, details) = crate::storage::details(&storage.backend);
        crate::storage::probe(implementation, &details)
            .await
            .map_err(|e| {
                HttpError::bad_request(
                    "storage_unusable",
                    format!("storage {:?}: {e}", storage.name),
                )
            })?;
        storages.push((storage.name.trim().to_owned(), implementation, details));
    }

    // What the admin chose about the project's statistics is stored with them, and a
    // choice made is a notice seen. A request without the fields (an older web app)
    // chooses nothing: both stay on, and the admins are told.
    let mut settings = Vec::new();
    for (key, choice) in [
        ("usage_statistics", req.usage_statistics),
        ("update_check", req.update_check),
    ] {
        if let Some(on) = choice {
            settings.push((key, if on { "true" } else { "false" }));
        }
    }
    if !settings.is_empty() {
        settings.push(("statistics_notice_seen", "true"));
    }
    // The same for the error reports, with a notice of their own: an admin who dismissed the
    // statistics' notice before this release is told about them later.
    if let Some(on) = req.error_reports {
        settings.push(("error_reports", if on { "true" } else { "false" }));
        settings.push(("error_reports_notice_seen", "true"));
    }

    let hash = hash_password(&req.admin_password);
    let (pk, account) = db::setup::run(
        &state.pool,
        req.admin_email.trim(),
        &hash,
        req.organization.trim(),
        &storages,
        &settings,
    )
    .await
    .map_err(|e| match e {
        SetupError::AlreadySetUp => already(),
        SetupError::Db(e) if constraint(&e) == Some("storage_name") => {
            HttpError::conflict("storage_name_taken", "two storages have the same name")
        }
        SetupError::Db(e) => e.into(),
    })?;
    // The settings the setup stored apply now, not at the next start.
    state.settings.set(
        crate::settings::Settings::load(&state.pool)
            .await
            .map_err(HttpError::internal)?,
    );
    // The error id follows the choice (the instance has had one since its start).
    crate::errors::sync(&state).await?;
    state.setup.pending.store(false, Ordering::Release);
    tracing::info!(%account, "instance set up");

    let (token, _) =
        db::account::create_session(&state.pool, account, None, agent.0.as_deref(), ip.0).await?;
    let mut headers = HeaderMap::new();
    set_session_cookie(&mut headers, &token.token);
    Ok((
        headers,
        Json(
            db::account::me(
                &state.pool,
                pk,
                state.settings.get().organization_creation_open,
            )
            .await?,
        ),
    ))
}

fn constraint(e: &sqlx::Error) -> Option<&str> {
    e.as_database_error().and_then(|d| d.constraint())
}
