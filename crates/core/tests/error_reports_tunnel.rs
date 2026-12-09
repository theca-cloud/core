//! The web app's error reports, relayed by its instance (theca/core#52): `POST
//! /api/v1/error-reports`. The browser posts a Sentry envelope to its own server, which sends
//! the events to the web project of a real GlitchTip as its own: same switch, 24 hours,
//! redaction and error id, and never to the DSN the envelope names.
//!
//! The switch and the id are the process's: the tests take turns, each in a web project of
//! its own.

#![allow(dead_code, unused_imports)] // the shared harness has more than these tests use

include!("common/harness.rs");
include!("common/glitchtip.rs");
include!("common/reporting.rs");

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ConnectInfo;
use theca_core::db::error_reporter;
use theca_core::errors::{self, ErrorReports};

/// A web project of the tracker for this test, and an instance relaying to it.
struct Relay {
    tracker: Glitchtip,
    project: TrackerProject,
    client: Arc<sentry::Client>,
    state: AppState,
    /// The error id the events must carry.
    id: uuid::Uuid,
}

/// The instance's state relaying to a project made for the test, its reports on and its id
/// made (and a day old, unless `young`).
async fn relay(pool: &PgPool, young: bool) -> Relay {
    theca_core::install_crypto_provider();
    let tracker = Glitchtip::from_env();
    let project = tracker.project().await;
    let client = errors::web_client(Some(&project.dsn), "web-test".into()).expect("a client");
    let state = AppState {
        errors: ErrorReports::default().with_web(Some(client.clone())),
        ..state(pool).await
    };
    errors::sync(&state).await.unwrap();
    if !young {
        age(pool).await;
        errors::sync(&state).await.unwrap();
    }
    let id = error_reporter::ensure(pool).await.unwrap().uuid;
    Relay {
        tracker,
        project,
        client,
        state,
        id,
    }
}

/// What `POST /api/v1/error-reports` answers, from `peer`.
async fn post(app: &Router, peer: &str, body: Vec<u8>) -> StatusCode {
    let mut request = Request::post("/api/v1/error-reports")
        .header("content-type", "text/plain;charset=UTF-8")
        .body(Body::from(body))
        .unwrap();
    let peer: SocketAddr = format!("{peer}:4000").parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    app.clone().oneshot(request).await.unwrap().status()
}

/// An envelope as the browser SDK writes it: a header naming a DSN, then items.
fn envelope(dsn: &str, items: &[(&str, &str)]) -> Vec<u8> {
    let mut text = format!(
        "{}\n",
        json!({ "event_id": uuid::Uuid::new_v4().simple().to_string(), "dsn": dsn,
                "sdk": { "name": "sentry.javascript.browser", "version": "11.21.0" } })
    );
    for (header, payload) in items {
        text.push_str(header);
        text.push('\n');
        text.push_str(payload);
        text.push('\n');
    }
    text.into_bytes()
}

/// A browser's event, with everything it could hold that must not leave: the page's address,
/// its cookie, the person, a path in a message and a breadcrumb.
fn browser_event(marker: &str) -> String {
    json!({
        "event_id": uuid::Uuid::new_v4().simple().to_string(),
        "timestamp": chrono::Utc::now().timestamp(),
        "platform": "javascript",
        "level": "error",
        "exception": { "values": [{
            "type": "Error",
            "value": format!("{marker} cannot open /home/alice/Photos/a.jpg for alice@example.com"),
        }] },
        "request": {
            "url": "https://alice.example.com/libraries/3f2b8c1e/a.jpg?token=abc",
            "headers": { "Cookie": "session=1", "User-Agent": "Mozilla" },
        },
        "user": { "email": "alice@example.com", "ip_address": "{{auto}}" },
        "server_name": "alice-laptop",
        "transaction": "/libraries/[id]",
        "breadcrumbs": { "values": [{ "category": "navigation", "message": "opened /home/alice/b.txt" }] },
    })
    .to_string()
}

const EVENT: &str = r#"{"type":"event"}"#;

#[sqlx::test]
async fn a_browsers_error_arrives_in_the_web_project_redacted_under_the_instances_error_id(
    pool: PgPool,
) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let r = relay(&pool, false).await;
    let app = router(r.state.clone());
    let marker = marker();
    let body = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &browser_event(&marker))],
    );
    assert_eq!(post(&app, "1.2.3.4", body).await, StatusCode::NO_CONTENT);
    flush_client(&r.client);

    let events = r.tracker.wait_for_events(&r.project, 1, 20).await;
    assert_eq!(events.len(), 1, "{events:?}");
    let text = events[0].to_string();
    assert!(text.contains(&marker), "{text}");
    for private in [
        "alice",
        "Alice",
        "token=abc",
        "Cookie",
        "session=1",
        "3f2b8c1e",
        "Photos",
    ] {
        assert!(!text.contains(private), "{private} left in {text}");
    }
    assert!(text.contains("[redacted]"), "{text}");
    assert_eq!(events[0]["user"]["id"], r.id.to_string());
    assert!(events[0]["user"].get("email").is_none(), "{text}");
    // The route pattern is the web app's to say, and ours to keep
    assert!(text.contains("/libraries/[id]"), "{text}");
    // It comes from a browser: not the system of this server added to it
    assert!(events[0]["contexts"].is_null(), "{text}");
}

/// A modified browser can put text in every field of the protocol (theca/core#56): what the
/// web app doesn't send never reaches the tracker, and the release is the instance's own.
#[sqlx::test]
async fn what_a_modified_browser_puts_outside_what_the_web_app_sends_never_arrives(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let r = relay(&pool, false).await;
    let app = router(r.state.clone());
    let marker = marker();
    let event = json!({
        "event_id": uuid::Uuid::new_v4().simple().to_string(),
        "timestamp": chrono::Utc::now().timestamp(),
        "platform": "LEAK-platform",
        "level": "error",
        "exception": { "values": [{
            "type": "Error",
            "value": format!("{marker} failed"),
            "module": "LEAK-module",
        }] },
        "release": "LEAK-release",
        "environment": "LEAK-environment",
        "dist": "LEAK-dist",
        "fingerprint": ["LEAK-fingerprint"],
        "logger": "LEAK-logger",
        "modules": { "LEAK-module": "1.0" },
        "tags": { "LEAK-tag": "LEAK-value" },
        "extra": { "LEAK-extra": "LEAK-value" },
        "contexts": {
            "device": { "name": "LEAK-device" },
            "browser": { "name": "LEAK-browser" },
            "custom": { "LEAK-custom": "LEAK-value" },
        },
        "sdk": { "name": "LEAK-sdk", "version": "0" },
        "transaction": "alice@LEAK-example.com",
    })
    .to_string();
    let body = envelope("https://key@errors.example.org/1", &[(EVENT, &event)]);
    assert_eq!(post(&app, "1.2.3.4", body).await, StatusCode::NO_CONTENT);
    flush_client(&r.client);

    let events = r.tracker.wait_for_events(&r.project, 1, 20).await;
    assert_eq!(events.len(), 1, "{events:?}");
    let text = events[0].to_string();
    // It arrived, and with what the web app sends...
    assert!(text.contains(&marker), "{text}");
    // ...and nothing else, the release being this server's own
    assert!(!text.contains("LEAK"), "{text}");
    assert!(text.contains("web-test"), "{text}");
}

#[sqlx::test]
async fn an_envelope_naming_another_dsn_still_lands_in_the_web_project(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let r = relay(&pool, false).await;
    let elsewhere = r.tracker.project().await;
    let app = router(r.state.clone());
    let marker = marker();
    // The envelope's header and the event name another project's DSN
    let body = envelope(&elsewhere.dsn, &[(EVENT, &browser_event(&marker))]);
    assert_eq!(post(&app, "1.2.3.4", body).await, StatusCode::NO_CONTENT);
    flush_client(&r.client);

    let landed = r.tracker.wait_for_events(&r.project, 1, 20).await;
    assert_eq!(landed.len(), 1, "{landed:?}");
    assert!(
        r.tracker.events(&elsewhere).await.is_empty(),
        "the DSN the browser named got a report"
    );
}

#[sqlx::test]
async fn only_the_events_of_an_envelope_are_relayed(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let r = relay(&pool, false).await;
    let app = router(r.state.clone());
    let (event, other) = (marker(), marker());
    let session =
        json!({ "sid": uuid::Uuid::new_v4().to_string(), "started": "2026-12-01T10:00:00Z",
                          "did": other, "status": "ok" })
        .to_string();
    let body = envelope(
        "https://key@errors.example.org/1",
        &[
            (r#"{"type":"session"}"#, &session),
            (
                r#"{"type":"attachment","filename":"a.txt","length":15}"#,
                "attached-marker",
            ),
            (EVENT, &browser_event(&event)),
        ],
    );
    assert_eq!(post(&app, "1.2.3.4", body).await, StatusCode::NO_CONTENT);
    flush_client(&r.client);
    let events = r.tracker.wait_for_events(&r.project, 1, 20).await;
    assert_eq!(events.len(), 1);
    assert!(events[0].to_string().contains(&event));
    assert!(!events[0].to_string().contains(&other));
    assert!(!events[0].to_string().contains("attached-marker"));
}

#[sqlx::test]
async fn a_report_over_200_kb_is_refused_and_one_just_under_is_taken(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let r = relay(&pool, false).await;
    let app = router(r.state.clone());
    let big = marker();
    let mut too_big = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &browser_event(&big))],
    );
    too_big.resize(200 * 1024 + 1, b' ');
    assert_eq!(
        post(&app, "1.2.3.4", too_big).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    let small = marker();
    let mut fits = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &browser_event(&small))],
    );
    fits.resize(200 * 1024, b' ');
    assert_eq!(post(&app, "1.2.3.4", fits).await, StatusCode::NO_CONTENT);
    flush_client(&r.client);
    let events = r.tracker.wait_for_events(&r.project, 1, 20).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].to_string().contains(&small));
    assert!(!events[0].to_string().contains(&big));
}

#[sqlx::test]
async fn the_limit_answers_429_per_address(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    sqlx::query("INSERT INTO setting (key, value) VALUES ('rate_limit_error_report_ip', '3/300')")
        .execute(&pool)
        .await
        .unwrap();
    let r = relay(&pool, false).await;
    let app = router(r.state.clone());
    let body = || {
        envelope(
            "https://key@errors.example.org/1",
            &[(EVENT, &browser_event(&marker()))],
        )
    };
    for _ in 0..3 {
        assert_eq!(post(&app, "1.2.3.4", body()).await, StatusCode::NO_CONTENT);
    }
    assert_eq!(
        post(&app, "1.2.3.4", body()).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(post(&app, "5.6.7.8", body()).await, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn while_the_reports_are_off_it_answers_204_and_relays_nothing(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let r = relay(&pool, false).await;
    // The operator forbids the reports
    let forbidden = AppState {
        errors: ErrorReports::forced_off(true).with_web(Some(r.client.clone())),
        ..r.state.clone()
    };
    errors::sync(&forbidden).await.unwrap();
    let off = marker();
    let body = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &browser_event(&off))],
    );
    assert_eq!(
        post(&router(forbidden), "1.2.3.4", body).await,
        StatusCode::NO_CONTENT
    );
    flush_client(&r.client);

    // On again (a new id, a day old): the one after it arrives, which proves the first had
    // time to
    errors::sync(&r.state).await.unwrap();
    age(&pool).await;
    errors::sync(&r.state).await.unwrap();
    let on = marker();
    let body = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &browser_event(&on))],
    );
    assert_eq!(
        post(&router(r.state.clone()), "1.2.3.4", body).await,
        StatusCode::NO_CONTENT
    );
    flush_client(&r.client);
    let events = r.tracker.wait_for_events(&r.project, 1, 20).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].to_string().contains(&on));
}

#[sqlx::test]
async fn nothing_is_relayed_in_the_first_24_hours(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let r = relay(&pool, true).await;
    let app = router(r.state.clone());
    // A browser tags its event as the admin's test, to leave before its first day is over
    let young = marker();
    let mut tagged: Value = serde_json::from_str(&browser_event(&young)).unwrap();
    tagged["tags"] = json!({ "theca.test": "true" });
    let body = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &tagged.to_string())],
    );
    assert_eq!(post(&app, "1.2.3.4", body).await, StatusCode::NO_CONTENT);
    flush_client(&r.client);

    age(&pool).await;
    errors::sync(&r.state).await.unwrap();
    let old = marker();
    let body = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &browser_event(&old))],
    );
    assert_eq!(post(&app, "1.2.3.4", body).await, StatusCode::NO_CONTENT);
    flush_client(&r.client);
    let events = r.tracker.wait_for_events(&r.project, 1, 20).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].to_string().contains(&old));
    assert!(!events[0].to_string().contains(&young));
}

#[sqlx::test]
async fn what_is_not_an_envelope_is_nothing(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let r = relay(&pool, false).await;
    let app = router(r.state.clone());
    for junk in [
        &b""[..],
        b"garbage",
        b"{}",
        b"{\"dsn\":\"x\"}\n{\"type\":\"event\"}\nnot json\n",
    ] {
        assert_eq!(
            post(&app, "1.2.3.4", junk.to_vec()).await,
            StatusCode::NO_CONTENT
        );
    }
    let marker = marker();
    let body = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &browser_event(&marker))],
    );
    assert_eq!(post(&app, "1.2.3.4", body).await, StatusCode::NO_CONTENT);
    flush_client(&r.client);
    let events = r.tracker.wait_for_events(&r.project, 1, 20).await;
    assert_eq!(events.len(), 1, "only the envelope arrives: {events:?}");
    assert!(events[0].to_string().contains(&marker), "{events:?}");
}

/// A debug build has no web project to relay to: the answer is the same.
#[sqlx::test]
async fn without_a_web_project_the_answer_is_still_204(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let state = state(&pool).await;
    assert!(state.errors.web.is_none());
    let body = envelope(
        "https://key@errors.example.org/1",
        &[(EVENT, &browser_event(&marker()))],
    );
    assert_eq!(
        post(&router(state), "1.2.3.4", body).await,
        StatusCode::NO_CONTENT
    );
}

/// A tracker that never answers delays no request: they are answered at once, the client
/// queues a few and drops the rest.
#[sqlx::test]
async fn a_tracker_that_never_answers_delays_no_request(pool: PgPool) {
    let _turn = ONE_AT_A_TIME.lock().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    theca_core::install_crypto_provider();
    let client = errors::web_client(
        Some(&format!("http://0123456789abcdef@{address}/1")),
        "web-test".into(),
    )
    .expect("a client");
    let state = AppState {
        errors: ErrorReports::default().with_web(Some(client.clone())),
        ..state(&pool).await
    };
    errors::sync(&state).await.unwrap();
    age(&pool).await;
    errors::sync(&state).await.unwrap();
    let app = router(state);

    let started = Instant::now();
    for i in 0..60 {
        let body = envelope(
            "https://key@errors.example.org/1",
            &[(EVENT, &browser_event(&format!("m{i}")))],
        );
        assert_eq!(
            post(&app, &format!("9.9.9.{i}"), body).await,
            StatusCode::NO_CONTENT
        );
    }
    // Sent one after the other, a report would take ten seconds
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "60 requests took {:?}",
        started.elapsed()
    );
    drop(errors::Reporting(vec![client]));
}
