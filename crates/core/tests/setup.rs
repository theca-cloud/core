//! The first-run setup, through the router, on a fresh database.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use theca_core::api::setup::SetupState;
use theca_core::api::{AppState, router};
use theca_core::settings::Settings;
use theca_core::storage::{Backends, UrlSigner};
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

async fn app(pool: &PgPool, token: Option<&str>) -> Router {
    router(state(pool, token).await)
}

async fn state(pool: &PgPool, token: Option<&str>) -> AppState {
    AppState {
        pool: pool.clone(),
        settings: theca_core::settings::LiveSettings::new(Settings::load(pool).await.unwrap()),
        signer: UrlSigner::new([9; 32], "http://test"),
        backends: Backends::new(pool.clone()),
        cipher: theca_core::keys::DataCipher::new(&[7; 32]),
        setup: SetupState::pending(token.map(str::to_owned)),
        limits: Default::default(),
        proxies: Default::default(),
        events: theca_core::events::Registry::new(theca_core::events::INTERVAL),
        stats: theca_core::stats::Stats::new(theca_core::stats::DEFAULT_URL, None).unwrap(),
        errors: Default::default(),
    }
}

/// `(status, body, Cookie header from Set-Cookie)`.
async fn send(
    app: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut request = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        request = request.header(*k, *v);
    }
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let cookies = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned())
        .collect::<Vec<_>>()
        .join("; ");
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        cookies,
    )
}

fn setup_body(storages: Value) -> Value {
    json!({
        "admin_email": "admin@x.ch",
        "admin_password": "a long password",
        "organization": "Acme",
        "storages": storages,
    })
}

fn filesystem(name: &str, dir: &tempfile::TempDir) -> Value {
    json!({ "name": name, "implementation": "filesystem", "path": dir.path() })
}

async fn setup(app: &Router, token: Option<&str>, body: Value) -> (StatusCode, Value, String) {
    let headers: Vec<(&str, &str)> = token
        .map(|t| ("x-theca-setup-token", t))
        .into_iter()
        .collect();
    send(app, "POST", "/api/v1/setup", &headers, Some(body)).await
}

async fn is_fresh(pool: &PgPool) -> bool {
    theca_core::db::setup::is_fresh(pool).await.unwrap()
}

/// The statistics' stored values after a setup, by key (the three settings it may write).
async fn statistics_settings(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT key, value FROM setting
         WHERE key IN ('usage_statistics', 'update_check', 'statistics_notice_seen')
         ORDER BY key",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The admin's choices at the setup are stored with it and apply at once (no restart),
/// and a choice made is a notice seen.
#[sqlx::test]
async fn the_setup_stores_the_statistics_choices(pool: PgPool) {
    let state = state(&pool, None).await;
    let app = router(state.clone());
    let dir = tempfile::tempdir().unwrap();
    let mut body = setup_body(json!([filesystem("Main", &dir)]));
    body["usage_statistics"] = json!(false);
    body["update_check"] = json!(false);
    let (status, me, _) = setup(&app, None, body).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(
        statistics_settings(&pool).await,
        [
            ("statistics_notice_seen".into(), "true".into()),
            ("update_check".into(), "false".into()),
            ("usage_statistics".into(), "false".into()),
        ]
    );
    let live = state.settings.get();
    assert!(!live.usage_statistics && !live.update_check && live.statistics_notice_seen);
}

/// A request without the choices (an older web app) chooses nothing: both stay on, and
/// the notice stays to be seen.
#[sqlx::test]
async fn the_setup_without_choices_leaves_the_statistics_on_and_the_notice_unseen(pool: PgPool) {
    let state = state(&pool, None).await;
    let app = router(state.clone());
    let dir = tempfile::tempdir().unwrap();
    let (status, me, _) = setup(&app, None, setup_body(json!([filesystem("Main", &dir)]))).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert!(statistics_settings(&pool).await.is_empty());
    let live = state.settings.get();
    assert!(live.usage_statistics && live.update_check && !live.statistics_notice_seen);
}

/// One choice made: the other is the default, and the notice is seen all the same.
#[sqlx::test]
async fn the_setup_with_one_choice_keeps_the_other_on(pool: PgPool) {
    let app = app(&pool, None).await;
    let dir = tempfile::tempdir().unwrap();
    let mut body = setup_body(json!([filesystem("Main", &dir)]));
    body["usage_statistics"] = json!(true);
    let (status, me, _) = setup(&app, None, body).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(
        statistics_settings(&pool).await,
        [
            ("statistics_notice_seen".into(), "true".into()),
            ("usage_statistics".into(), "true".into()),
        ]
    );
}

/// The error reports' stored values after a setup, by key.
async fn error_report_settings(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT key, value FROM setting
         WHERE key IN ('error_reports', 'error_reports_notice_seen') ORDER BY key",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn error_ids(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM error_reporter")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The admin's choice about the error reports is stored with the setup, a choice made is
/// a notice seen (their own, not the statistics'), and a choice of no erases the id the
/// instance had made at its start.
#[sqlx::test]
async fn the_setup_stores_the_error_reports_choice(pool: PgPool) {
    let state = state(&pool, None).await;
    theca_core::errors::sync(&state).await.unwrap();
    assert_eq!(
        error_ids(&pool).await,
        1,
        "an instance has an id from its start"
    );
    let app = router(state.clone());
    let dir = tempfile::tempdir().unwrap();
    let mut body = setup_body(json!([filesystem("Main", &dir)]));
    body["error_reports"] = json!(false);
    let (status, me, _) = setup(&app, None, body).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(
        error_report_settings(&pool).await,
        [
            ("error_reports".into(), "false".into()),
            ("error_reports_notice_seen".into(), "true".into()),
        ]
    );
    let live = state.settings.get();
    assert!(!live.error_reports && live.error_reports_notice_seen);
    assert!(
        !live.statistics_notice_seen,
        "the statistics' notice is another one"
    );
    assert_eq!(
        error_ids(&pool).await,
        0,
        "the id is erased with the choice"
    );
}

/// A request without the choice (an older web app) chooses nothing: the reports stay on,
/// the id stays, and the notice stays to be seen.
#[sqlx::test]
async fn the_setup_without_the_error_reports_choice_leaves_them_on_and_the_notice_unseen(
    pool: PgPool,
) {
    let state = state(&pool, None).await;
    theca_core::errors::sync(&state).await.unwrap();
    let app = router(state.clone());
    let dir = tempfile::tempdir().unwrap();
    let (status, me, _) = setup(&app, None, setup_body(json!([filesystem("Main", &dir)]))).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert!(error_report_settings(&pool).await.is_empty());
    let live = state.settings.get();
    assert!(live.error_reports && !live.error_reports_notice_seen);
    assert_eq!(error_ids(&pool).await, 1);
}

/// A choice to keep them on is a choice made all the same: the notice is seen.
#[sqlx::test]
async fn the_setup_choice_to_keep_the_error_reports_on_is_a_notice_seen(pool: PgPool) {
    let app = app(&pool, None).await;
    let dir = tempfile::tempdir().unwrap();
    let mut body = setup_body(json!([filesystem("Main", &dir)]));
    body["error_reports"] = json!(true);
    let (status, me, _) = setup(&app, None, body).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(
        error_report_settings(&pool).await,
        [
            ("error_reports".into(), "true".into()),
            ("error_reports_notice_seen".into(), "true".into()),
        ]
    );
    assert_eq!(error_ids(&pool).await, 1, "kept on: the id is made");
}

#[sqlx::test]
async fn fresh_instance_serves_only_the_setup(pool: PgPool) {
    let app = app(&pool, Some(TOKEN)).await;
    let (status, body, _) = send(&app, "GET", "/api/v1/setup", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "required": true, "token_required": true }));
    let (status, body, _) = send(&app, "GET", "/api/v1/libraries", &[], None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "setup_required");
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(json!({ "email": "a", "password": "b" })),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test]
async fn setup_once(pool: PgPool) {
    let app = app(&pool, Some(TOKEN)).await;
    let (main, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let body = setup_body(json!([
        filesystem("Main", &main),
        filesystem("Other", &other)
    ]));

    // The token is required.
    for token in [None, Some("wrong")] {
        let (status, refused, _) = setup(&app, token, body.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(refused["code"], "invalid_setup_token");
    }
    assert!(is_fresh(&pool).await);

    let (status, me, cookies) = setup(&app, Some(TOKEN), body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["email"], "admin@x.ch");
    assert_eq!(me["organizations"][0]["name"], "Acme");
    let (admin, verified): (bool, bool) =
        sqlx::query_as("SELECT instance_admin, verified FROM account")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(admin && verified);
    let storages: Vec<(String, bool)> =
        sqlx::query_as("SELECT name, is_default FROM storage ORDER BY pk")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(storages, [("Main".into(), true), ("Other".into(), false)]);

    // Set up: every route answers, no restart; the setup is closed.
    let (_, status_body, _) = send(&app, "GET", "/api/v1/setup", &[], None).await;
    assert_eq!(
        status_body,
        json!({ "required": false, "token_required": false })
    );
    let (status, again, _) = setup(&app, Some(TOKEN), body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(again["code"], "already_set_up");

    // The admin is logged in, and libraries land on the default storage.
    let organization = me["organizations"][0]["organization"].clone();
    let create = json!({ "name": "Docs", "organization": organization });
    let (status, library, _) = send(
        &app,
        "POST",
        "/api/v1/libraries",
        &[("cookie", &cookies)],
        Some(create),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{library}");
    let storage: String =
        sqlx::query_scalar("SELECT s.name FROM library l JOIN storage s ON s.pk = l.storage")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(storage, "Main");
    let login = json!({ "email": "admin@x.ch", "password": "a long password" });
    let (status, _, _) = send(&app, "POST", "/api/v1/auth/login", &[], Some(login)).await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn broken_setups_change_nothing(pool: PgPool) {
    let app = app(&pool, Some(TOKEN)).await;
    let dir = tempfile::tempdir().unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    let under_a_file =
        json!({ "name": "Bad", "implementation": "filesystem", "path": file.path().join("x") });
    let no_key = json!({
        "name": "S3", "implementation": "s3", "host": "http://localhost:1", "region": "r", "bucket": "b",
        "access_key_file": "/nonexistent/key", "secret_key_file": "/nonexistent/secret",
    });
    for (storages, code) in [
        (
            json!([filesystem("Good", &dir), under_a_file]),
            "storage_unusable",
        ),
        (json!([no_key]), "storage_unusable"),
        (
            json!([filesystem("Same", &dir), filesystem("SAME", &dir)]),
            "storage_name_taken",
        ),
        (json!([]), "invalid_setup"),
    ] {
        let (_, refused, _) = setup(&app, Some(TOKEN), setup_body(storages)).await;
        assert_eq!(refused["code"], code, "{refused}");
        assert!(is_fresh(&pool).await);
    }
    let mut short = setup_body(json!([filesystem("Good", &dir)]));
    short["admin_password"] = json!("short");
    let (_, refused, _) = setup(&app, Some(TOKEN), short).await;
    assert_eq!(refused["code"], "weak_password");
    let count: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM account) + (SELECT count(*) FROM storage)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn open_setup_needs_no_token(pool: PgPool) {
    let app = app(&pool, None).await;
    let (_, status, _) = send(&app, "GET", "/api/v1/setup", &[], None).await;
    assert_eq!(status["token_required"], false);
    let dir = tempfile::tempdir().unwrap();
    let (status, _, _) = setup(&app, None, setup_body(json!([filesystem("Main", &dir)]))).await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn concurrent_setups_one_wins(pool: PgPool) {
    let app = app(&pool, Some(TOKEN)).await;
    let dir = tempfile::tempdir().unwrap();
    let body = setup_body(json!([filesystem("Main", &dir)]));
    let (a, b) = tokio::join!(
        setup(&app, Some(TOKEN), body.clone()),
        setup(&app, Some(TOKEN), body)
    );
    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    let admins: i64 = sqlx::query_scalar("SELECT count(*) FROM account")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(admins, 1);
}

/// Testing a storage during the setup: the token, only while not set up.
#[sqlx::test]
async fn setup_storage_test(pool: PgPool) {
    let app = app(&pool, Some("the-token")).await;
    let dir = tempfile::tempdir().unwrap();
    let storage = json!({ "implementation": "filesystem", "path": dir.path() });
    let test = |token: Option<&'static str>| {
        let (app, storage) = (&app, storage.clone());
        async move {
            let headers: Vec<(&str, &str)> = token
                .map(|t| ("x-theca-setup-token", t))
                .into_iter()
                .collect();
            send(
                app,
                "POST",
                "/api/v1/setup/storage-test",
                &headers,
                Some(storage),
            )
            .await
        }
    };

    let (status, body, _) = test(None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "invalid_setup_token");
    let (status, body, _) = test(Some("the-token")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true, "{body}");

    let (status, _, _) = setup(
        &app,
        Some("the-token"),
        setup_body(json!([filesystem("main", &dir)])),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body, _) = test(Some("the-token")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "already_set_up");
}
