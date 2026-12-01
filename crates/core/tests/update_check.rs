//! The instance's daily update check (stats.theca.rs): the job against the real collector
//! (its crate, started in this process), the first-check flags, the settings, what a
//! collector that fails does, and what the admins read.

#![allow(dead_code, unused_imports)] // the shared harness has more than these tests use

include!("common/harness.rs");
include!("common/stats.rs");

use theca_core::db::update_check;
use theca_core::jobs::{self, Job};
use theca_core::stats::{DEFAULT_URL, PROJECT_URL, Stats};

/// The state of an instance that reports to `stats`.
async fn state_reporting_to(pool: &PgPool, stats: Stats) -> AppState {
    AppState {
        stats,
        ..state(pool).await
    }
}

async fn admin_world(pool: PgPool) -> World {
    let w = world(Kind::Filesystem, pool).await;
    w.sql("UPDATE account SET instance_admin = true WHERE pk = 1")
        .await;
    w
}

#[sqlx::test]
async fn the_job_counts_a_first_check_then_a_plain_one(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    assert_eq!(collector.rows("SELECT count(*) FROM check_count").await, 0);

    // The first check of the day, the week and the month ...
    assert_eq!(Job::UpdateCheck.run(&state).await.unwrap(), 1);
    assert_eq!(collector.rows("SELECT count(*) FROM check_count").await, 1);
    let (component, version, os, arch, package, d, w, m): (String, String, String, String, String, bool, bool, bool) =
        sqlx::query_as(
            "SELECT component, version, os, arch, package, new_day, new_week, new_month FROM check_count",
        )
        .fetch_one(&collector.db)
        .await
        .unwrap();
    assert_eq!(
        (component.as_str(), version.as_str(), package.as_str()),
        ("instance", env!("CARGO_PKG_VERSION"), "other")
    );
    assert_eq!(
        (os.as_str(), arch.as_str()),
        (std::env::consts::OS, std::env::consts::ARCH)
    );
    assert_eq!((d, w, m), (true, true, true));

    // ... then one the same day: counted again, with no flag.
    assert_eq!(Job::UpdateCheck.run(&state).await.unwrap(), 1);
    assert_eq!(collector.rows("SELECT count(*) FROM check_count").await, 2);
    assert_eq!(
        collector
            .rows("SELECT count(*) FROM check_count WHERE NOT new_day AND NOT new_week AND NOT new_month")
            .await,
        1
    );
    // Nothing identifies the instance: the collector has no installation for it.
    assert_eq!(collector.rows("SELECT count(*) FROM installation").await, 0);
    collector.stop(&pool).await;
}

#[sqlx::test]
async fn the_flags_follow_the_last_answered_check(pool: PgPool) {
    let at = |expr: &'static str| {
        let pool = pool.clone();
        async move {
            update_check::record(&pool, None, "https://x")
                .await
                .unwrap();
            sqlx::query(&format!("UPDATE update_check SET checked_at = {expr}"))
                .execute(&pool)
                .await
                .unwrap();
            update_check::firsts(&pool).await.unwrap()
        }
    };
    // Never answered: all three.
    assert_eq!(update_check::firsts(&pool).await.unwrap(), "dwm");
    // A year ago: all three.
    assert_eq!(at("now() - interval '1 year'").await, "dwm");
    // This UTC day already: none.
    assert_eq!(
        at("date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'").await,
        ""
    );
    // The last second of yesterday: a new day (and, on a Monday or the 1st, more).
    assert!(
        at("date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' - interval '1 second'")
            .await
            .starts_with('d')
    );
    // The last second before this ISO week: a new week, so a new day too.
    assert!(
        at("date_trunc('week', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' - interval '1 second'")
            .await
            .starts_with("dw")
    );
    // The last second before this month: a new month, so a new day too.
    let first = at(
        "date_trunc('month', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' - interval '1 second'",
    )
    .await;
    assert!(first.starts_with('d') && first.ends_with('m'), "{first}");
    // This week's Monday, if it is in this month: a new day only if it is not today.
    let this_month = at("greatest(date_trunc('week', now() AT TIME ZONE 'UTC'), date_trunc('month', now() AT TIME ZONE 'UTC')) AT TIME ZONE 'UTC'").await;
    assert!(!this_month.contains('m'), "{this_month}");
    assert!(!this_month.contains('w'), "{this_month}");
    // It is a new day unless that Monday or 1st is today: the week and the month flags
    // are their own, not the day's.
    use chrono::Datelike;
    let today = chrono::Utc::now();
    let is_today = today.weekday() == chrono::Weekday::Mon || today.day() == 1;
    assert_eq!(this_month, if is_today { "" } else { "d" });
}

#[sqlx::test]
async fn a_new_answer_replaces_the_last_one(pool: PgPool) {
    update_check::record(&pool, Some("1.0.0"), "https://example.test/one")
        .await
        .unwrap();
    sqlx::query("UPDATE update_check SET checked_at = now() - interval '3 days'")
        .execute(&pool)
        .await
        .unwrap();
    update_check::record(&pool, Some("2.0.0"), "https://example.test/two")
        .await
        .unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM update_check")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    let last = update_check::last(&pool).await.unwrap().unwrap();
    assert_eq!(last.latest.as_deref(), Some("2.0.0"));
    assert_eq!(last.url.as_deref(), Some("https://example.test/two"));
    assert!(last.checked_at > chrono::Utc::now() - chrono::Duration::minutes(1));
}

/// The flags the job sends, read at the collector, after an answer of a given age.
#[sqlx::test]
async fn the_job_sends_the_flags_of_the_last_answer_s_age(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    let last_flags = || async {
        sqlx::query_as::<_, (bool, bool, bool)>(
            "SELECT new_day, new_week, new_month FROM check_count ORDER BY pk DESC LIMIT 1",
        )
        .fetch_one(&collector.db)
        .await
        .unwrap()
    };
    let answered_at = |expr: &'static str| {
        let pool = pool.clone();
        async move {
            update_check::record(&pool, None, "https://example.test/ce")
                .await
                .unwrap();
            sqlx::query(&format!("UPDATE update_check SET checked_at = {expr}"))
                .execute(&pool)
                .await
                .unwrap();
        }
    };

    // Answered earlier today (UTC): no flag.
    answered_at("date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'").await;
    Job::UpdateCheck.run(&state).await.unwrap();
    assert_eq!(last_flags().await, (false, false, false));

    // The last second before this ISO week: a new day and a new week.
    answered_at(
        "date_trunc('week', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' - interval '1 second'",
    )
    .await;
    Job::UpdateCheck.run(&state).await.unwrap();
    let (day, week, _) = last_flags().await;
    assert!(day && week);

    // A year ago: all three.
    answered_at("now() - interval '1 year'").await;
    Job::UpdateCheck.run(&state).await.unwrap();
    assert_eq!(last_flags().await, (true, true, true));
    collector.stop(&pool).await;
}

#[sqlx::test]
async fn a_ce_reports_the_ce_version_and_its_package(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let state = state_reporting_to(&pool, Stats::new(&collector.url, Some("1.5.0")).unwrap()).await;
    Job::UpdateCheck.run(&state).await.unwrap();
    let (version, package): (String, String) =
        sqlx::query_as("SELECT version, package FROM check_count")
            .fetch_one(&collector.db)
            .await
            .unwrap();
    assert_eq!((version.as_str(), package.as_str()), ("1.5.0", "ce"));
    collector.stop(&pool).await;
}

#[sqlx::test]
async fn with_the_setting_off_nothing_is_sent_and_nothing_kept(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    sqlx::query("INSERT INTO setting (key, value) VALUES ('update_check', 'false')")
        .execute(&pool)
        .await
        .unwrap();
    let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
    assert!(!state.settings.get().update_check);
    assert_eq!(Job::UpdateCheck.run(&state).await.unwrap(), 0);
    assert_eq!(collector.rows("SELECT count(*) FROM check_count").await, 0);
    assert!(update_check::last(&pool).await.unwrap().is_none());
    collector.stop(&pool).await;
}

#[sqlx::test]
async fn a_collector_that_is_down_fails_the_run_and_the_instance_goes_on(pool: PgPool) {
    let w = admin_world(pool).await;
    update_check::record(&w.pool, Some("1.0.0"), "https://example.test/ce")
        .await
        .unwrap();
    let before = update_check::last(&w.pool).await.unwrap().unwrap();
    let state = state_reporting_to(&w.pool, Stats::new(&nothing_listens(), None).unwrap()).await;

    let error = Job::UpdateCheck.run(&state).await.unwrap_err();
    assert!(
        error.to_string().contains("asking the collector"),
        "{error}"
    );
    // The last answer is as it was.
    let after = update_check::last(&w.pool).await.unwrap().unwrap();
    assert_eq!(
        (after.checked_at, after.latest.as_deref()),
        (before.checked_at, Some("1.0.0"))
    );

    // As a job: the run is recorded as a failure with its reason, and the server serves.
    let run = jobs::start(&w.pool, Job::UpdateCheck)
        .await
        .unwrap()
        .unwrap();
    jobs::execute(state, Job::UpdateCheck, run).await;
    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM job_run WHERE job = 'update_check'")
            .fetch_one(&w.pool)
            .await
            .unwrap();
    assert_eq!(status, "failure");
    assert!(error.unwrap().contains("asking the collector"));
    let health = w
        .app
        .clone()
        .oneshot(Request::get("/api/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
}

#[sqlx::test]
async fn a_collector_that_answers_an_error_or_nonsense_fails_the_run_and_keeps_the_answer(
    pool: PgPool,
) {
    update_check::record(&pool, Some("1.0.0"), "https://example.test/ce")
        .await
        .unwrap();
    for (status, body) in [
        (500, "oops"),
        // An error status is an error even when its body reads as an answer.
        (
            500,
            r#"{"latest":"9.9.9","url":"https://example.test/other"}"#,
        ),
        (200, "not json at all"),
        (200, r#"{"latest":"1.9.0"}"#),
        // An answer that parses but that an admin page must not show: a link that isn't
        // http(s), a "version" that isn't one.
        (200, r#"{"latest":"1.9.0","url":"javascript:alert(1)"}"#),
        (
            200,
            r#"{"latest":"<b>9.9.9</b>","url":"https://example.test/ce"}"#,
        ),
        (
            200,
            r#"{"latest":"1.9.0-rc","url":"https://example.test/ce"}"#,
        ),
        (200, r#"{"latest":"1.9.0","url":"not a url"}"#),
    ] {
        let collector = Fixed::start("/v1/check/instance", status, body).await;
        let state = state_reporting_to(&pool, Stats::new(&collector.url, None).unwrap()).await;
        assert!(
            Job::UpdateCheck.run(&state).await.is_err(),
            "{status} {body}"
        );
        assert_eq!(collector.hits(), 1, "{status} {body}");
        let last = update_check::last(&pool).await.unwrap().unwrap();
        assert_eq!(last.latest.as_deref(), Some("1.0.0"), "{status} {body}");
    }
}

#[sqlx::test]
async fn the_admin_reads_the_answer_and_where_it_comes_from(pool: PgPool) {
    let collector = Collector::start(&pool).await;
    let w = admin_world(pool).await;
    let bob = w.as_user(2).await;
    let refused = bob.get::<Value>("/api/v1/admin/update").await.unwrap_err();
    assert_eq!(
        (refused.0, refused.1["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("admin_required"))
    );

    // An instance of the project's own collector, before any answer. Nothing is sent: only
    // the admin's page is read (a debug build's default collector isn't ours).
    let ours = Stats::new(PROJECT_URL, None).unwrap();
    let ours = state_reporting_to(&w.pool, ours).await;
    let alice = w.as_user_on(router(ours), 1).await;
    let info: api::UpdateInfo = alice.get("/api/v1/admin/update").await.unwrap();
    assert_eq!(info.current, env!("CARGO_PKG_VERSION"));
    assert!(info.latest.is_none() && info.url.is_none() && info.checked_at.is_none());
    assert!(
        info.target.is_none(),
        "the project's own collector is not named"
    );

    // The same instance, a CE reporting to another collector, after one check.
    let stats = Stats::new(&collector.url, Some("1.5.0")).unwrap();
    let state = state_reporting_to(&w.pool, stats).await;
    Job::UpdateCheck.run(&state).await.unwrap();
    let admin = w.as_user_on(router(state), 1).await;
    let info: api::UpdateInfo = admin.get("/api/v1/admin/update").await.unwrap();
    assert_eq!(info.current, "1.5.0");
    assert_eq!(info.latest.as_deref(), Some("1.9.0"));
    assert_eq!(
        info.url.as_deref(),
        Some("https://hub.docker.com/r/thecacloud/ce")
    );
    assert!(info.checked_at.is_some());
    assert_eq!(info.target.as_deref(), Some(collector.url.as_str()));
    collector.stop(&w.pool).await;
}

#[test]
fn the_project_collector_is_ours_and_another_is_named() {
    theca_core::install_crypto_provider();
    assert!(Stats::new(PROJECT_URL, None).unwrap().is_default());
    assert!(
        Stats::new("https://stats.theca.rs/", None)
            .unwrap()
            .is_default()
    );
    assert!(
        !Stats::new("https://stats.example.org", None)
            .unwrap()
            .is_default()
    );
}

/// A debug build (every test server, `cargo run`, computer's test servers) defaults to a
/// collector that isn't ours, so it can't count as an instance: only a release build reaches
/// the project's, unless `STATS_URL` says so.
#[test]
#[cfg(debug_assertions)]
fn a_debug_build_defaults_to_a_collector_that_is_not_ours() {
    theca_core::install_crypto_provider();
    assert_eq!(DEFAULT_URL, "http://127.0.0.1:9");
    assert_ne!(DEFAULT_URL, PROJECT_URL);
    assert!(!Stats::new(DEFAULT_URL, None).unwrap().is_default());
}
