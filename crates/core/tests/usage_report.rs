//! The usage report (stats.theca.rs): what an instance sends while its usage statistics
//! are on, when, and the one erasure when they are turned off. Against the real
//! collector, started by the test, and read through its database.

#![allow(dead_code, unused_imports)] // the shared harness has more than these tests use

include!("common/harness.rs");
include!("common/stats.rs");

use theca_core::db::{installation, usage};
use theca_core::jobs::{self, Job};
use theca_core::stats::{self, Stats};

async fn state_reporting_to(pool: &PgPool, stats: Stats) -> AppState {
    AppState {
        stats,
        ..state(pool).await
    }
}

/// The admin settings call, as account 1 (made an instance admin).
async fn admin(w: &World, state: AppState) -> Client {
    w.sql("UPDATE account SET instance_admin = true WHERE pk = 1")
        .await;
    w.as_user_on(router(state), 1).await
}

/// Makes the instance's id old enough to report.
async fn age_the_installation(pool: &PgPool) {
    sqlx::query("UPDATE installation SET created_at = now() - interval '25 hours'")
        .execute(pool)
        .await
        .unwrap();
}

async fn installations(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM installation")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Waits until the collector's `sql` count is `expected` (the erasure is sent in the
/// background), and fails if it never is.
async fn eventually(collector: &Collector, sql: &str, expected: i64) {
    for _ in 0..100 {
        if collector.rows(sql).await == expected {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(collector.rows(sql).await, expected, "{sql}");
}

#[sqlx::test]
async fn a_new_instance_sends_nothing_on_its_first_day_then_one_report_a_day(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let w = world(Kind::Filesystem, pool.clone()).await;
    let state = state_reporting_to(&pool, Stats::new(&collector.url, Some("1.5.0")).unwrap()).await;

    // The first run makes the id and sends nothing.
    assert_eq!(Job::UsageReport.run(&state).await.unwrap(), 0);
    assert_eq!(installations(&pool).await, 1);
    assert_eq!(collector.rows("SELECT count(*) FROM installation").await, 0);
    assert_eq!(collector.rows("SELECT count(*) FROM report").await, 0);

    // 23 hours on is still the first day.
    sqlx::query("UPDATE installation SET created_at = now() - interval '23 hours'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(Job::UsageReport.run(&state).await.unwrap(), 0);
    assert_eq!(collector.rows("SELECT count(*) FROM report").await, 0);

    // 24 hours on: one report, under that id, as a CE of that version.
    age_the_installation(&pool).await;
    assert_eq!(Job::UsageReport.run(&state).await.unwrap(), 1);
    let uuid: Uuid = sqlx::query_scalar("SELECT uuid FROM installation")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (known, component): (Uuid, String) =
        sqlx::query_as("SELECT uuid, component FROM installation")
            .fetch_one(&collector.db)
            .await
            .unwrap();
    assert_eq!((known, component.as_str()), (uuid, "instance"));
    let (version, package, os, arch): (String, String, String, String) =
        sqlx::query_as("SELECT version, package, os, arch FROM report")
            .fetch_one(&collector.db)
            .await
            .unwrap();
    assert_eq!((version.as_str(), package.as_str()), ("1.5.0", "ce"));
    assert_eq!(
        (os.as_str(), arch.as_str()),
        (std::env::consts::OS, std::env::consts::ARCH)
    );
    let reported: bool = sqlx::query_scalar("SELECT last_report_at IS NOT NULL FROM installation")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(reported);

    // A second run the same day, after a library was made, replaces the report with the
    // new numbers: still one report.
    let before: Value = sqlx::query_scalar("SELECT counts FROM report")
        .fetch_one(&collector.db)
        .await
        .unwrap();
    assert_eq!(before["libraries"], "0");
    w.as_user(1).await.create_library("docs").await;
    assert_eq!(Job::UsageReport.run(&state).await.unwrap(), 1);
    assert_eq!(collector.rows("SELECT count(*) FROM report").await, 1);
    assert_eq!(collector.rows("SELECT count(*) FROM installation").await, 1);
    let after: Value = sqlx::query_scalar("SELECT counts FROM report")
        .fetch_one(&collector.db)
        .await
        .unwrap();
    assert_eq!(after["libraries"], "1");
    collector.stop(&pool).await;
}

/// The numbers the report carries, each rounded, from known data.
#[sqlx::test]
async fn the_report_holds_rounded_numbers_of_what_the_instance_holds(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let w = world(Kind::Filesystem, pool.clone()).await;
    let mut alice = w.as_user(1).await;
    let docs = alice.create_library("docs").await;
    alice
        .upload(&docs, new_file(&docs, "a.txt"), &data(100, 1))
        .await
        .unwrap();
    // A second account active.
    let _bob = w.as_user(2).await;
    // The upload stored a few bytes: say it is 2 GB (a chunk is 8 MiB at most, which the
    // schema checks, so that check goes from this test's own database).
    w.sql(
        "ALTER TABLE chunk DROP CONSTRAINT chunk_stored_size;
         UPDATE chunk SET stored_size = 2000000000",
    )
    .await;

    let counts = usage::counts(&pool).await.unwrap();
    assert_eq!(
        counts,
        json!({
            "accounts": "2-10",
            "accounts_active_30d": "2-10",
            "organizations": "2-10",
            "libraries": "1",
            "stored_bytes": "<10 GB",
            "storage_kinds": "fs",
            "oidc": false,
            "clients_1d": { "web": "2-10", "computer": "0", "mobile": "0", "other": "0" },
            "clients_30d": { "web": "2-10", "computer": "0", "mobile": "0", "other": "0" },
        })
    );

    // The report sends exactly these.
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    Job::UsageReport.run(&state).await.unwrap();
    age_the_installation(&pool).await;
    assert_eq!(Job::UsageReport.run(&state).await.unwrap(), 1);
    let sent: Value = sqlx::query_scalar("SELECT counts FROM report")
        .fetch_one(&collector.db)
        .await
        .unwrap();
    assert_eq!(sent, counts);
    collector.stop(&pool).await;
}

/// What the counts are made of at the edges: a library in the trash, both kinds of
/// storage, a session that wasn't seen for 30 days.
#[sqlx::test]
async fn the_counts_leave_out_what_isnt_there_any_more(pool: PgPool) {
    let w = world(Kind::Filesystem, pool.clone()).await;
    let alice = w.as_user(1).await;
    alice.create_library("docs").await;
    w.sql("UPDATE library SET deleted_at = now()").await;
    w.sql("UPDATE token SET last_seen = now() - interval '31 days'")
        .await;
    w.sql("UPDATE storage SET implementation = 's3' WHERE pk = 2")
        .await;
    // Organization 2 becomes an account's personal one: only company organizations count.
    w.sql("UPDATE organization SET personal_of = 3 WHERE pk = 2")
        .await;
    // A provider that is off isn't one the instance has; on, it is.
    w.sql(
        "INSERT INTO identity_provider (name, issuer, client_id, client_secret_file, enabled)
         VALUES ('idp', 'https://idp.example', 'id', '/secret', false)",
    )
    .await;
    let counts = usage::counts(&pool).await.unwrap();
    assert_eq!(counts["oidc"], false);
    w.sql("UPDATE identity_provider SET enabled = true").await;
    assert_eq!(usage::counts(&pool).await.unwrap()["oidc"], true);
    assert_eq!(counts["organizations"], "1");
    assert_eq!(counts["libraries"], "0");
    assert_eq!(counts["storage_kinds"], "both");
    assert_eq!(counts["accounts_active_30d"], "0");
    assert_eq!(counts["clients_30d"]["web"], "0");
}

/// An account is active once, however many sessions it has; the clients are sessions.
#[sqlx::test]
async fn an_account_with_two_sessions_is_one_active_account_and_two_clients(pool: PgPool) {
    let w = world(Kind::Filesystem, pool.clone()).await;
    let _first = w.as_user(1).await;
    let _second = w.as_user(1).await;
    let counts = usage::counts(&pool).await.unwrap();
    assert_eq!(counts["accounts_active_30d"], "1");
    assert_eq!(counts["clients_1d"]["web"], "2-10");
}

#[sqlx::test]
async fn a_failed_send_is_not_recorded_and_the_next_run_sends_again(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let _ = world(Kind::Filesystem, pool.clone()).await;
    let down = state_reporting_to(&pool, Stats::new(&nothing_listens(), None).unwrap()).await;
    Job::UsageReport.run(&down).await.unwrap();
    age_the_installation(&pool).await;
    let error = Job::UsageReport.run(&down).await.unwrap_err();
    assert!(
        error.to_string().contains("asking the collector"),
        "{error}"
    );
    let reported: bool = sqlx::query_scalar("SELECT last_report_at IS NOT NULL FROM installation")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!reported);

    let up = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    assert_eq!(Job::UsageReport.run(&up).await.unwrap(), 1);
    assert_eq!(collector.rows("SELECT count(*) FROM report").await, 1);
    collector.stop(&pool).await;
}

#[sqlx::test]
async fn an_error_status_is_a_failure_not_a_report(pool: PgPool) {
    let refusing = Fixed::start("/v1/report", 400, "no").await;
    let state = state_reporting_to(&pool, Stats::new(&refusing.url, None).unwrap()).await;
    Job::UsageReport.run(&state).await.unwrap();
    age_the_installation(&pool).await;
    assert!(Job::UsageReport.run(&state).await.is_err());
    assert_eq!(refusing.hits(), 1);
    let reported: bool = sqlx::query_scalar("SELECT last_report_at IS NOT NULL FROM installation")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!reported);
}

#[sqlx::test]
async fn with_the_statistics_off_nothing_is_made_or_sent(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    sqlx::query("INSERT INTO setting (key, value) VALUES ('usage_statistics', 'false')")
        .execute(&pool)
        .await
        .unwrap();
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    assert_eq!(Job::UsageReport.run(&state).await.unwrap(), 0);
    assert_eq!(installations(&pool).await, 0);
    assert_eq!(collector.rows("SELECT count(*) FROM report").await, 0);
    collector.stop(&pool).await;
}

/// Turning the statistics off erases the id here, and once there: the installation goes,
/// one departure is counted; turning them on again makes another id.
#[sqlx::test]
async fn turning_the_statistics_off_erases_the_installation_once(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let w = world(Kind::Filesystem, pool.clone()).await;
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    Job::UsageReport.run(&state).await.unwrap();
    age_the_installation(&pool).await;
    Job::UsageReport.run(&state).await.unwrap();
    let first: Uuid = sqlx::query_scalar("SELECT uuid FROM installation")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(collector.rows("SELECT count(*) FROM installation").await, 1);
    assert_eq!(collector.rows("SELECT count(*) FROM departure").await, 0);

    let admin = admin(&w, state.clone()).await;
    let settings: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "usage_statistics": "false" }),
        )
        .await
        .unwrap();
    assert!(settings.iter().all(|s| s.locked.is_none()));
    assert_eq!(installations(&pool).await, 0);
    eventually(&collector, "SELECT count(*) FROM installation", 0).await;
    eventually(&collector, "SELECT count(*) FROM departure", 1).await;
    assert_eq!(collector.rows("SELECT count(*) FROM report").await, 0);

    // Off: the job sends nothing and makes no id, and a second PATCH off asks nothing more.
    assert_eq!(
        Job::UsageReport
            .run(&state_after(&pool, &collector).await)
            .await
            .unwrap(),
        0
    );
    assert_eq!(installations(&pool).await, 0);
    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "usage_statistics": "false" }),
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        collector
            .rows("SELECT sum(count)::bigint FROM departure")
            .await,
        1
    );

    // On again: a new id, unrelated to the first.
    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "usage_statistics": null }),
        )
        .await
        .unwrap();
    let state = state_after(&pool, &collector).await;
    Job::UsageReport.run(&state).await.unwrap();
    let second: Uuid = sqlx::query_scalar("SELECT uuid FROM installation")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_ne!(first, second);
    collector.stop(&pool).await;
}

/// The state as the server has it after the settings changed (reloaded from the database).
async fn state_after(pool: &PgPool, collector: &Collector) -> AppState {
    state_reporting_to(pool, Stats::new(&collector.url, None).unwrap()).await
}

/// A collector that is down at that moment: the id is gone all the same, and no later
/// run sends anything (nothing is retried).
#[sqlx::test]
async fn the_erasure_is_not_retried_when_the_collector_is_down(pool: PgPool) {
    let w = world(Kind::Filesystem, pool.clone()).await;
    let down = Fixed::start_any(500).await;
    let state = state_reporting_to(&pool, Stats::new(&down.url, None).unwrap()).await;
    Job::UsageReport.run(&state).await.unwrap();
    assert_eq!(installations(&pool).await, 1);

    let admin = admin(&w, state.clone()).await;
    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "usage_statistics": "false" }),
        )
        .await
        .unwrap();
    assert_eq!(installations(&pool).await, 0);
    for _ in 0..100 {
        if down.hits() > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(down.hits(), 1, "asked once");
    // Another run, with the statistics off: nothing more is sent.
    let off = state_reporting_to(&pool, Stats::new(&down.url, None).unwrap()).await;
    assert_eq!(Job::UsageReport.run(&off).await.unwrap(), 0);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(down.hits(), 1, "not asked again");
}

/// `USAGE_STATISTICS=off`: the setting is shown locked, a change is refused (even back
/// to the default), the job sends nothing and makes no id.
#[sqlx::test]
async fn the_operator_can_force_the_statistics_off(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let w = world(Kind::Filesystem, pool.clone()).await;
    let stats = Stats::new(&collector.url, None)
        .unwrap()
        .with_usage_statistics_off(true);
    let state = state_reporting_to(&pool, stats).await;
    let admin = admin(&w, state.clone()).await;

    let settings: Vec<api::SettingInfo> = admin.get("/api/v1/admin/settings").await.unwrap();
    let locked: Vec<&str> = settings
        .iter()
        .filter(|s| s.locked.is_some())
        .map(|s| s.key.as_str())
        .collect();
    assert_eq!(locked, ["usage_statistics"]);
    assert_eq!(
        settings
            .iter()
            .find(|s| s.key == "usage_statistics")
            .unwrap()
            .locked
            .as_deref(),
        Some("Turned off by USAGE_STATISTICS on the server")
    );

    for value in [json!("true"), json!(null), json!("false")] {
        let refused = admin
            .json::<Value>(
                "PATCH",
                "/api/v1/admin/settings",
                &json!({ "usage_statistics": value }),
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

    assert_eq!(Job::UsageReport.run(&state).await.unwrap(), 0);
    age_the_installation(&pool).await;
    assert_eq!(Job::UsageReport.run(&state).await.unwrap(), 0);
    assert_eq!(installations(&pool).await, 0);
    assert_eq!(collector.rows("SELECT count(*) FROM report").await, 0);
    collector.stop(&pool).await;
}

/// Started with `USAGE_STATISTICS=off` and an id from an earlier run: it is erased once.
#[sqlx::test]
async fn a_start_with_the_statistics_forced_off_erases_an_old_id(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let on = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    Job::UsageReport.run(&on).await.unwrap();
    age_the_installation(&pool).await;
    Job::UsageReport.run(&on).await.unwrap();
    assert_eq!(collector.rows("SELECT count(*) FROM installation").await, 1);

    let off = state_reporting_to(
        &pool,
        Stats::new(&collector.url, None)
            .unwrap()
            .with_usage_statistics_off(true),
    )
    .await;
    stats::forget(&off).await.unwrap();
    assert_eq!(installations(&pool).await, 0);
    eventually(&collector, "SELECT count(*) FROM installation", 0).await;
    eventually(&collector, "SELECT count(*) FROM departure", 1).await;
    collector.stop(&pool).await;
}

/// Turning the statistics off when no id was ever made asks the collector for nothing.
#[sqlx::test]
async fn turning_the_statistics_off_without_an_id_erases_nothing(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let w = world(Kind::Filesystem, pool.clone()).await;
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    assert_eq!(installations(&pool).await, 0);
    let admin = admin(&w, state).await;
    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "usage_statistics": "false" }),
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(collector.rows("SELECT count(*) FROM departure").await, 0);
    collector.stop(&pool).await;
}

/// A failed erasure says what failed and not which installation it was for: the error
/// goes to the logs, and an admin reads the job history.
#[sqlx::test]
async fn an_error_asking_the_collector_does_not_carry_the_installation_id(pool: PgPool) {
    let stats = Stats::new(&nothing_listens(), None).unwrap();
    let uuid = Uuid::new_v4();
    let error = stats.erase(uuid).await.unwrap_err();
    let said = format!("{error} / {error:?}");
    assert!(said.contains("asking the collector"), "{said}");
    assert!(!said.contains(&uuid.to_string()), "{said}");
    let error = stats.report(uuid, json!({})).await.unwrap_err();
    assert!(!format!("{error} / {error:?}").contains(&uuid.to_string()));
    drop(pool);
}

/// The erasure waits for a report being sent: with the lock held (as the job holds it
/// while it sends), `forget` has not taken the id, and takes it as soon as it is free.
#[sqlx::test]
async fn an_erasure_waits_for_the_report_in_flight(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    Job::UsageReport.run(&state).await.unwrap();
    assert_eq!(installations(&pool).await, 1);

    let lock = installation::lock(&pool).await.unwrap();
    let forgetting = tokio::spawn({
        let state = state.clone();
        async move { stats::forget(&state).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!forgetting.is_finished(), "forget didn't wait for the lock");
    assert_eq!(installations(&pool).await, 1);

    drop(lock);
    forgetting.await.unwrap().unwrap();
    assert_eq!(installations(&pool).await, 0);
    collector.stop(&pool).await;
}

/// A report that waited for the lock while the statistics were turned off sends nothing
/// and makes no id.
#[sqlx::test]
async fn a_report_that_waited_while_the_statistics_were_turned_off_is_not_sent(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    let lock = installation::lock(&pool).await.unwrap();
    let running = tokio::spawn({
        let state = state.clone();
        async move { Job::UsageReport.run(&state).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!running.is_finished(), "the job didn't wait for the lock");

    // The admin turns the statistics off meanwhile.
    sqlx::query("INSERT INTO setting (key, value) VALUES ('usage_statistics', 'false')")
        .execute(&pool)
        .await
        .unwrap();
    state
        .settings
        .set(theca_core::settings::Settings::load(&pool).await.unwrap());
    drop(lock);
    assert_eq!(running.await.unwrap().unwrap(), 0);
    assert_eq!(installations(&pool).await, 0);
    assert_eq!(collector.rows("SELECT count(*) FROM report").await, 0);
    collector.stop(&pool).await;
}

/// On a fresh instance nothing is sent or made until the admin has been through the
/// setup, and then what they chose is respected.
#[sqlx::test]
async fn the_jobs_wait_for_the_setup_and_then_respect_its_choices(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let state = AppState {
        setup: theca_core::api::setup::SetupState::pending(None),
        ..state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await
    };
    let (stop, stopping) = tokio::sync::watch::channel(false);
    let _jobs = jobs::spawn_all(state.clone(), stopping);
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert_eq!(collector.rows("SELECT count(*) FROM check_count").await, 0);
    assert_eq!(installations(&pool).await, 0);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM job_run")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(runs, 0, "a job ran before the setup");

    // The admin keeps the usage statistics and turns the update check off.
    let dir = tempfile::tempdir().unwrap();
    let body = json!({
        "admin_email": "admin@x.ch",
        "admin_password": "a long password",
        "organization": "Acme",
        "storages": [{ "name": "Main", "implementation": "filesystem", "path": dir.path() }],
        "usage_statistics": true,
        "update_check": false,
    });
    let response = router(state.clone())
        .oneshot(
            Request::post("/api/v1/setup")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // The jobs start: the report job makes the id (it sends nothing in its first day), the
    // update check, turned off, sends nothing.
    for _ in 0..200 {
        if installations(&pool).await == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(installations(&pool).await, 1, "the report job never ran");
    assert_eq!(collector.rows("SELECT count(*) FROM check_count").await, 0);
    let _ = stop.send(true);
    collector.stop(&pool).await;
}

#[test]
fn the_buckets_at_their_edges() {
    for (n, bucket) in [
        (-1, "0"),
        (0, "0"),
        (1, "1"),
        (2, "2-10"),
        (10, "2-10"),
        (11, "11-100"),
        (100, "11-100"),
        (101, "101-1000"),
        (1000, "101-1000"),
        (1001, ">1000"),
        (i64::MAX, ">1000"),
    ] {
        assert_eq!(stats::count_bucket(n), bucket, "{n}");
    }
    for (n, bucket) in [
        (0, "<1 GB"),
        (999_999_999, "<1 GB"),
        (1_000_000_000, "<10 GB"),
        (9_999_999_999, "<10 GB"),
        (10_000_000_000, "<100 GB"),
        (99_999_999_999, "<100 GB"),
        (100_000_000_000, "<1 TB"),
        (999_999_999_999, "<1 TB"),
        (1_000_000_000_000, "<10 TB"),
        (9_999_999_999_999, "<10 TB"),
        (10_000_000_000_000, ">=10 TB"),
        (i64::MAX, ">=10 TB"),
    ] {
        assert_eq!(stats::bytes_bucket(n), bucket, "{n}");
    }
}
