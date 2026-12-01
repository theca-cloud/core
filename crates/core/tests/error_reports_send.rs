//! What an instance sends as error reports (theca/core#51): its panics and the `error!` of
//! Theca's crates, redacted, under its error id, only while they are on and after the first
//! 24 hours. In memory with the real SDK for what an event holds, and against a real
//! GlitchTip (a project made for this test binary) for what arrives.
//!
//! The SDK, its subscriber and the switch are the process's own: the tests that send share
//! them, one at a time (`serially`), each marking its events with an id of its own.

#![allow(dead_code, unused_imports)] // the shared harness has more than these tests use

include!("common/harness.rs");
include!("common/glitchtip.rs");
include!("common/reporting.rs");

use std::sync::Arc;
use std::time::{Duration, Instant};

use sentry::protocol::{Event, User};
use theca_core::db::error_reporter;
use theca_core::errors::{self, ErrorReports};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The id an in-memory test sanitizes with.
const ID: uuid::Uuid = uuid::Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);

/// A subscriber with the layers `main` installs, for one closure.
fn with_the_layers<R>(f: impl FnOnce() -> R) -> R {
    let subscriber = tracing_subscriber::registry()
        .with(errors::error_layer())
        .with(errors::breadcrumb_layer());
    tracing::subscriber::with_default(subscriber, f)
}

/// What the SDK would send for `f`, in memory: the real client and layers, `sanitize` as the
/// `before_send` (the switch is the process's and has its own tests below), and a host name,
/// an account and a request that must not leave.
fn captured(f: impl FnOnce()) -> Vec<Event<'static>> {
    let mut options = sentry::ClientOptions::default();
    options.server_name = Some("secret-host".into());
    options.send_default_pii = false;
    options.before_send = Some(Arc::new(|event| Some(errors::sanitize(event, ID))));
    sentry::test::with_captured_events_options(
        || {
            sentry::configure_scope(|scope| {
                scope.set_user(Some(User {
                    id: Some("alice-account".into()),
                    email: Some("alice@example.com".into()),
                    ip_address: Some(sentry::protocol::IpAddress::Auto),
                    ..Default::default()
                }));
            });
            with_the_layers(f);
        },
        options,
    )
}

#[test]
fn an_error_of_ours_leaves_redacted_with_no_host_no_account_and_its_warnings_as_breadcrumbs() {
    let events = captured(|| {
        tracing::warn!(target: "theca_core::dav", "opened /home/alice/Documents/a.txt");
        tracing::error!(
            target: "theca_core::jobs",
            path = "C:\\Users\\Alice Smith\\a.txt",
            "job failed for alice@example.com: https://example.com/a?token=abc"
        );
    });
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    let json = serde_json::to_string(event).unwrap();
    for private in [
        "alice",
        "Alice",
        "secret-host",
        "example.com",
        "token=abc",
        "Documents",
    ] {
        assert!(!json.contains(private), "{private} left in {json}");
    }
    assert!(json.contains("[redacted]"), "{json}");
    // The field's value is in the event, in its own context, redacted
    let Some(sentry::protocol::Context::Other(fields)) = event.contexts.get("Rust Tracing Fields")
    else {
        panic!("no tracing fields in {:?}", event.contexts);
    };
    assert_eq!(fields["path"], "[redacted]");
    assert_eq!(event.server_name, None);
    assert!(event.request.is_none());
    let user = event.user.as_ref().expect("the error id");
    assert_eq!(user.id.as_deref(), Some(ID.to_string().as_str()));
    assert!(user.email.is_none() && user.ip_address.is_none() && user.username.is_none());
    // The warning before it came along, redacted, and the code's own place stays
    assert_eq!(event.breadcrumbs.values.len(), 1);
    assert_eq!(
        event.breadcrumbs.values[0].message.as_deref(),
        Some("opened [redacted]")
    );
    assert!(
        json.contains("theca_core::jobs"),
        "the code location is ours: {json}"
    );
}

#[test]
fn a_browsers_event_keeps_nothing_of_its_page() {
    use sentry::protocol::{Context, Frame, Mechanism};
    let mut event = Event {
        culprit: Some("/home/alice/x.js in f".into()),
        ..Default::default()
    };
    let mut mechanism = Mechanism {
        description: Some("handled at /home/alice/y.js".into()),
        ..Default::default()
    };
    mechanism
        .data
        .insert("url".into(), "https://alice.example.com/a?token=abc".into());
    event.exception.values.push(sentry::protocol::Exception {
        ty: "Error".into(),
        mechanism: Some(mechanism),
        stacktrace: Some(sentry::protocol::Stacktrace {
            frames: vec![Frame {
                filename: Some("https://cloud.example.org/_app/immutable/x.js?v=abc#top".into()),
                function: Some("render".into()),
                lineno: Some(3),
                context_line: Some("const owner = 'alice@example.com';".into()),
                pre_context: vec!["// alice's notes".into()],
                post_context: vec!["// more".into()],
                vars: [("secret".to_owned(), "alice".into())].into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    });
    event.contexts.insert(
        "page".into(),
        Context::Other([("where".to_owned(), "/home/alice/Photos/a.jpg".into())].into()),
    );
    event.contexts.insert(
        "Rust Tracing Location".into(),
        Context::Other([("file".to_owned(), "crates/core/src/jobs.rs".into())].into()),
    );
    let event = errors::sanitize(event, ID);
    let json = serde_json::to_string(&event).unwrap();
    for private in [
        "alice",
        "cloud.example.org",
        "token=abc",
        "const owner",
        "secret",
    ] {
        assert!(!json.contains(private), "{private} left in {json}");
    }
    assert_eq!(event.culprit, None);
    let frame = &event.exception.values[0]
        .stacktrace
        .as_ref()
        .unwrap()
        .frames[0];
    assert_eq!(frame.filename.as_deref(), Some("x.js"));
    assert_eq!(frame.function.as_deref(), Some("render"));
    assert_eq!(frame.lineno, Some(3));
    // Our own code's place is ours, and stays as it is
    assert!(json.contains("crates/core/src/jobs.rs"), "{json}");
}

#[test]
fn what_another_crate_logs_never_leaves() {
    let events = captured(|| {
        tracing::error!(target: "hyper_util::client", "connect to alice's server failed");
        tracing::warn!(target: "sqlx::query", "slow statement for alice");
        // Only `warn!` is kept as a breadcrumb, and only of ours
        tracing::info!(target: "theca_core::jobs", "job done");
        tracing::error!(target: "theca_core::jobs", "ours");
    });
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].breadcrumbs.values.is_empty(), "{events:?}");
}

#[test]
fn sanitize_strips_what_the_sdk_could_add() {
    let mut event = Event {
        server_name: Some("secret-host".into()),
        request: Some(sentry::protocol::Request {
            url: Some("https://example.com/a?token=abc".parse().unwrap()),
            headers: [("Cookie".to_owned(), "session=1".to_owned())].into(),
            ..Default::default()
        }),
        user: Some(User {
            email: Some("alice@example.com".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    event
        .extra
        .insert("path".into(), "/home/alice/a.txt".into());
    event
        .tags
        .insert("where".into(), "/home/alice/a.txt".into());
    let event = errors::sanitize(event, ID);
    let json = serde_json::to_string(&event).unwrap();
    assert!(!json.contains("alice") && !json.contains("secret-host") && !json.contains("Cookie"));
    assert_eq!(
        event.user.unwrap().id.as_deref(),
        Some(ID.to_string().as_str())
    );
}

#[test]
fn the_path_of_the_machine_that_built_the_binary_is_dropped_from_the_frames() {
    let mut event = Event::default();
    event.exception.values.push(sentry::protocol::Exception {
        ty: "Panic".into(),
        value: Some("failed at /home/alice/a.txt".into()),
        stacktrace: Some(sentry::protocol::Stacktrace {
            frames: vec![sentry::protocol::Frame {
                filename: Some("jobs.rs".into()),
                abs_path: Some("/woodpecker/src/crates/core/src/jobs.rs".into()),
                function: Some("theca_core::jobs::run".into()),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    });
    let event = errors::sanitize(event, ID);
    let exception = &event.exception.values[0];
    assert_eq!(exception.value.as_deref(), Some("failed at [redacted]"));
    let frame = &exception.stacktrace.as_ref().unwrap().frames[0];
    assert_eq!(frame.abs_path, None);
    assert_eq!(frame.filename.as_deref(), Some("jobs.rs"));
    assert_eq!(frame.function.as_deref(), Some("theca_core::jobs::run"));
}

/// A tracker that doesn't answer holds nothing of the instance: a burst of errors returns
/// (a report sent in turn would take ten seconds each), and stopping the server gives up on it
/// after two seconds. The id is old enough and the reports are on, so the errors do reach the
/// transport, and the tracker does take the connection and say nothing.
#[sqlx::test]
async fn a_tracker_that_never_answers_delays_nothing(pool: PgPool) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_tracker, _turn) = serially().await;
    reporting(&pool, true).await;
    // A server that takes every connection and says nothing, on a thread of its own: the
    // test blocks this one
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let counted = accepted.clone();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept() {
            counted.fetch_add(1, Ordering::SeqCst);
            held.push(socket);
        }
    });
    let client = errors::client(
        &format!("http://0123456789abcdef@{address}/1"),
        "test".into(),
    )
    .expect("a client");
    let hub = Arc::new(sentry::Hub::new(
        Some(client.clone()),
        Arc::new(Default::default()),
    ));

    let started = Instant::now();
    sentry::Hub::run(hub, || {
        with_the_layers(|| {
            for i in 0..100 {
                tracing::error!(target: "theca_core::jobs", "failure {i}");
            }
        });
    });
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "100 errors took {:?}",
        started.elapsed()
    );

    // The fault happened: the transport reached the tracker, which holds the report
    let deadline = Instant::now() + Duration::from_secs(5);
    while accepted.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "the tracker was never reached");
        std::thread::sleep(Duration::from_millis(50));
    }

    // What stopping the server does: gives up on a tracker that holds the report being sent
    let closing = Instant::now();
    drop(errors::Reporting(vec![client]));
    assert!(
        closing.elapsed() < Duration::from_millis(3200),
        "stopping waited {:?}",
        closing.elapsed()
    );
}

/// What reaches out to a server that isn't ours fails with the network: a warning, never a
/// report. The rest of the jobs are ours.
#[test]
fn only_the_jobs_that_reach_out_fail_as_a_warning() {
    use theca_core::jobs::Job;
    let reaching: Vec<&str> = Job::ALL
        .into_iter()
        .filter(|job| job.reaches_out())
        .map(Job::name)
        .collect();
    assert_eq!(reaching, ["email_send", "update_check", "usage_report"]);
}

// ---- Against the real GlitchTip ----

struct Tracker {
    glitchtip: Glitchtip,
    project: TrackerProject,
    _sdk: errors::Reporting,
}

static TRACKER: tokio::sync::OnceCell<Tracker> = tokio::sync::OnceCell::const_new();

/// The tracker, its project, and the SDK started on it (once for this binary), and the lock
/// that makes the tests that send take turns.
async fn serially() -> (&'static Tracker, tokio::sync::MutexGuard<'static, ()>) {
    let turn = ONE_AT_A_TIME.lock().await;
    let tracker = TRACKER
        .get_or_init(|| async {
            let glitchtip = Glitchtip::from_env();
            let project = glitchtip.project().await;
            let sdk = errors::Reporting(vec![
                errors::init(Some(&project.dsn), "theca-core@test".into())
                    .expect("the SDK starts on the project's DSN"),
            ]);
            tracing_subscriber::registry()
                .with(errors::error_layer())
                .with(errors::breadcrumb_layer())
                .init();
            Tracker {
                glitchtip,
                project,
                _sdk: sdk,
            }
        })
        .await;
    // A test thread has a hub of its own, a copy of the process's from when it first used one
    sentry::Hub::current().bind_client(sentry::Hub::main().client());
    (tracker, turn)
}

/// Sends what the SDK holds now.
fn flush() {
    flush_client(&sentry::Hub::main().client().expect("the SDK is started"));
}

impl Tracker {
    /// The event that holds `marker`, once it is readable (up to 20 seconds).
    async fn event_with(&self, marker: &str) -> Option<Value> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let events = self.glitchtip.events(&self.project).await;
            if let Some(found) = events.into_iter().find(|e| e.to_string().contains(marker)) {
                return Some(found);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Whether anything holding `marker` is there once `later`, which does arrive, is: the
    /// tracker has then had time for the first (events are stored in the order they come).
    async fn never_arrived(&self, marker: &str, later: &str) -> bool {
        self.event_with(later)
            .await
            .expect("the later event arrives");
        !self
            .glitchtip
            .events(&self.project)
            .await
            .iter()
            .any(|e| e.to_string().contains(marker))
    }
}

/// The instance's state with the reports on, its id made and `aged` (or young), the switch
/// of the process in line with it.
async fn reporting(pool: &PgPool, aged: bool) -> AppState {
    let state = state(pool).await;
    errors::sync(&state).await.unwrap();
    if aged {
        age(pool).await;
        errors::sync(&state).await.unwrap();
    }
    state
}

#[sqlx::test]
async fn an_error_of_ours_arrives_redacted_under_the_error_id(pool: PgPool) {
    let (tracker, _turn) = serially().await;
    let state = reporting(&pool, true).await;
    let id = error_reporter::ensure(&pool).await.unwrap().uuid;
    let marker = marker();
    tracing::error!(target: "theca_core::jobs", "failed {marker} on /home/alice/a.txt");
    flush();
    let event = tracker
        .event_with(&marker)
        .await
        .expect("the error arrives");
    let text = event.to_string();
    assert!(
        text.contains("[redacted]") && !text.contains("alice"),
        "{text}"
    );
    assert_eq!(event["user"]["id"], id.to_string());
    assert!(!text.contains("server_name"), "{text}");
    // GlitchTip does report the contexts when an event has them: its answer for a browser's
    // event (no contexts, the tunnel's tests) is the absence of them, not of the key
    assert!(!event["contexts"].is_null(), "{text}");
    drop(state);
}

#[sqlx::test]
async fn a_panic_arrives(pool: PgPool) {
    let (tracker, _turn) = serially().await;
    reporting(&pool, true).await;
    let marker = marker();
    let text = format!("boom {marker} /home/alice/a.txt");
    // As a task of the server would: the panic hook runs wherever the panic is caught
    let _ = std::thread::spawn(move || panic!("{text}")).join();
    flush();
    let event = tracker
        .event_with(&marker)
        .await
        .expect("the panic arrives");
    let text = event.to_string();
    assert!(
        text.contains("[redacted]") && !text.contains("alice"),
        "{text}"
    );
}

#[sqlx::test]
async fn what_another_crate_logs_does_not_arrive(pool: PgPool) {
    let (tracker, _turn) = serially().await;
    reporting(&pool, true).await;
    let (other, ours) = (marker(), marker());
    tracing::error!(target: "hyper_util::client", "{other}");
    tracing::error!(target: "theca_core::jobs", "{ours}");
    flush();
    assert!(tracker.never_arrived(&other, &ours).await);
}

#[sqlx::test]
async fn turned_off_nothing_leaves_and_turned_on_again_it_does(pool: PgPool) {
    let (tracker, _turn) = serially().await;
    let w = world(Kind::Filesystem, pool.clone()).await;
    let state = reporting(&pool, true).await;
    w.sql("UPDATE account SET instance_admin = true WHERE pk = 1")
        .await;
    let admin = w.as_user_on(router(state.clone()), 1).await;

    let before = marker();
    tracing::error!(target: "theca_core::jobs", "{before}");
    flush();
    assert!(
        tracker.event_with(&before).await.is_some(),
        "with the reports on, the first arrives"
    );

    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "error_reports": "false" }),
        )
        .await
        .unwrap();
    let off = marker();
    tracing::error!(target: "theca_core::jobs", "{off}");
    flush();

    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "error_reports": "true" }),
        )
        .await
        .unwrap();
    // A new id is a new installation, and starts its 24 hours
    age(&pool).await;
    errors::sync(&state).await.unwrap();
    let again = marker();
    tracing::error!(target: "theca_core::jobs", "{again}");
    flush();
    assert!(tracker.never_arrived(&off, &again).await);
}

#[sqlx::test]
async fn nothing_leaves_in_the_first_24_hours(pool: PgPool) {
    let (tracker, _turn) = serially().await;
    reporting(&pool, false).await;
    let young = marker();
    tracing::error!(target: "theca_core::jobs", "{young}");
    flush();

    age(&pool).await;
    errors::sync(&state(&pool).await).await.unwrap();
    let old = marker();
    tracing::error!(target: "theca_core::jobs", "{old}");
    flush();
    assert!(tracker.never_arrived(&young, &old).await);
}

#[sqlx::test]
async fn the_admins_test_arrives_at_once_and_is_refused_when_off(pool: PgPool) {
    let (tracker, _turn) = serially().await;
    let w = world(Kind::Filesystem, pool.clone()).await;
    // A young id: the test is the admin's own act, and doesn't wait for the first day
    let state = reporting(&pool, false).await;
    w.sql("UPDATE account SET instance_admin = true WHERE pk = 1")
        .await;
    let admin = w.as_user_on(router(state.clone()), 1).await;
    let (status, _) = admin
        .call(
            "POST",
            "/api/v1/admin/error-reports/test",
            Some(b"{}".to_vec()),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    flush();
    let event = tracker
        .event_with("Theca error report test")
        .await
        .expect("the test arrives");
    assert!(event.to_string().contains("theca.test"), "{event}");

    // Not an admin: refused
    let user = w.as_user_on(router(state.clone()), 2).await;
    let (status, _) = user
        .call(
            "POST",
            "/api/v1/admin/error-reports/test",
            Some(b"{}".to_vec()),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Off: refused
    let _: Vec<api::SettingInfo> = admin
        .json(
            "PATCH",
            "/api/v1/admin/settings",
            &json!({ "error_reports": "false" }),
        )
        .await
        .unwrap();
    let (status, body) = admin
        .call(
            "POST",
            "/api/v1/admin/error-reports/test",
            Some(b"{}".to_vec()),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(&body).contains("error_reports_off"));
}

/// A debug build reports to no one by itself: tests, `cargo run` and the servers a repo's tests
/// build never reach the project's tracker.
#[cfg(debug_assertions)]
#[test]
fn a_debug_build_has_nowhere_to_report_by_default() {
    assert_eq!(errors::DEFAULT_DSN, None);
    assert_eq!(theca_core::config::error_reports_dsn(None).unwrap(), None);
}
