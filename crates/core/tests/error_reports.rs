//! The error reports' switch and id (theca/core#50): what an instance stores and shows
//! about them, before anything is sent (the reports themselves: theca/core#51).

#![allow(dead_code, unused_imports)] // the shared harness has more than these tests use

include!("common/harness.rs");
include!("common/reporting.rs");

use theca_core::db::error_reporter;
use theca_core::errors::{self, ErrorReports};

async fn rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM error_reporter")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn instance(client: &Client) -> api::Instance {
    client.get("/api/v1/instance").await.unwrap()
}

/// One row at most, the same id until it is erased, a new one after.
#[sqlx::test]
async fn the_error_id_is_made_once_kept_and_replaced_after_it_was_erased(pool: PgPool) {
    assert_eq!(rows(&pool).await, 0);
    let first = error_reporter::ensure(&pool).await.unwrap();
    assert!(
        !errors::quiet_period_over(first.created_at),
        "a new id is not 24 hours old"
    );
    let again = error_reporter::ensure(&pool).await.unwrap();
    assert_eq!(first.uuid, again.uuid);
    assert_eq!(rows(&pool).await, 1);

    sqlx::query("UPDATE error_reporter SET created_at = now() - interval '25 hours'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(errors::quiet_period_over(
        error_reporter::ensure(&pool).await.unwrap().created_at
    ));

    error_reporter::forget(&pool).await.unwrap();
    assert_eq!(rows(&pool).await, 0);
    let second = error_reporter::ensure(&pool).await.unwrap();
    assert_ne!(first.uuid, second.uuid, "a new id, unrelated to the old");
    assert!(!errors::quiet_period_over(second.created_at));
}

/// A second row can't be made, whatever the code does.
#[sqlx::test]
async fn the_error_id_table_holds_one_row_at_most(pool: PgPool) {
    error_reporter::ensure(&pool).await.unwrap();
    let second = sqlx::query("INSERT INTO error_reporter DEFAULT VALUES")
        .execute(&pool)
        .await;
    assert!(second.is_err(), "a second id was accepted");
    assert_eq!(rows(&pool).await, 1);
}

/// The id follows the setting: gone when it is turned off, a new one when it is turned on.
#[sqlx::test]
async fn turning_the_reports_off_erases_the_id_and_turning_them_on_makes_a_new_one(pool: PgPool) {
    let w = world(Kind::Filesystem, pool.clone()).await;
    let state = state(&pool).await;
    errors::sync(&state).await.unwrap();
    assert_eq!(rows(&pool).await, 1, "an instance that reports has an id");
    let before = error_reporter::ensure(&pool).await.unwrap().uuid;
    let admin = admin(&w, state).await;
    assert!(instance(&admin).await.error_reports);

    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "error_reports": "false" }),
        )
        .await
        .unwrap();
    assert_eq!(rows(&pool).await, 0, "turned off: the id is erased");
    assert!(!instance(&admin).await.error_reports);

    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "error_reports": "true" }),
        )
        .await
        .unwrap();
    assert_eq!(rows(&pool).await, 1);
    let after = error_reporter::ensure(&pool).await.unwrap().uuid;
    assert_ne!(before, after, "turned on again: a new installation");
    assert!(instance(&admin).await.error_reports);
}

/// `ERROR_REPORTS=off`: the setting is shown locked, a change is refused (even back to the
/// default), the web app is told they are off, and no id is made.
#[sqlx::test]
async fn the_operator_can_force_the_error_reports_off(pool: PgPool) {
    let w = world(Kind::Filesystem, pool.clone()).await;
    let state = AppState {
        errors: ErrorReports::forced_off(true),
        ..state(&pool).await
    };
    errors::sync(&state).await.unwrap();
    let admin = admin(&w, state).await;

    let settings: Vec<api::SettingInfo> = admin.get("/api/v1/admin/settings").await.unwrap();
    let locked: Vec<&str> = settings
        .iter()
        .filter(|s| s.locked.is_some())
        .map(|s| s.key.as_str())
        .collect();
    assert_eq!(locked, ["error_reports"]);
    assert_eq!(
        settings
            .iter()
            .find(|s| s.key == "error_reports")
            .unwrap()
            .locked
            .as_deref(),
        Some("Turned off by ERROR_REPORTS on the server")
    );

    for value in [json!("true"), json!(null), json!("false")] {
        let refused = admin
            .json::<Value>(
                "PATCH",
                "/api/v1/admin/settings",
                &json!({ "error_reports": value }),
            )
            .await
            .unwrap_err();
        assert_eq!(refused.0, StatusCode::BAD_REQUEST);
        assert_eq!(refused.1["code"], "setting_locked");
    }
    // Another setting is still changeable, with the locked one left alone.
    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "update_check": "false" }),
        )
        .await
        .unwrap();

    // The stored setting says on (the default), the answer to the web app says off.
    assert!(!instance(&admin).await.error_reports);
    assert_eq!(rows(&pool).await, 0);
}

/// Started with `ERROR_REPORTS=off` and an id from an earlier run: it is erased.
#[sqlx::test]
async fn a_start_with_the_reports_forced_off_erases_an_old_id(pool: PgPool) {
    error_reporter::ensure(&pool).await.unwrap();
    assert_eq!(rows(&pool).await, 1);
    let state = AppState {
        errors: ErrorReports::forced_off(true),
        ..state(&pool).await
    };
    errors::sync(&state).await.unwrap();
    assert_eq!(rows(&pool).await, 0);
}

/// What the web app reads before anyone logs in, for a server that doesn't know the
/// field (an older one): off.
#[test]
fn an_answer_without_the_field_reads_as_off() {
    let old: api::Instance = serde_json::from_value(json!({
        "name": "Theca", "registration": false, "password_strength": 3
    }))
    .unwrap();
    assert!(!old.error_reports);
}

/// An older web app's request (no field) is still understood by this server.
#[test]
fn a_setup_request_without_the_field_chooses_nothing() {
    let old: api::Setup = serde_json::from_value(json!({
        "admin_email": "a@b.ch", "admin_password": "a long password",
        "organization": "Acme", "storages": []
    }))
    .unwrap();
    assert_eq!(old.error_reports, None);
}

/// The admin's test has nowhere to go in a build with no DSN (a debug build's default, and
/// none was given): the reports are on, and the answer says why nothing was sent.
#[sqlx::test]
async fn the_admins_test_has_nowhere_to_go_without_a_dsn(pool: PgPool) {
    let w = world(Kind::Filesystem, pool.clone()).await;
    let state = state(&pool).await;
    errors::sync(&state).await.unwrap();
    let admin = admin(&w, state).await;
    assert!(instance(&admin).await.error_reports, "the reports are on");
    let (status, body) = admin
        .call(
            "POST",
            "/api/v1/admin/error-reports/test",
            Some(b"{}".to_vec()),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(&body).contains("error_reports_nowhere"));
}
