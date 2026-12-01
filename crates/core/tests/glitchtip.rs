//! The tests' GlitchTip (scripts/dev.sh, scripts/glitchtip.sh): that a project made for a test
//! receives what is posted to its DSN and nobody else's, which every error report test relies
//! on.

#![allow(dead_code, unused_imports)] // the shared harness has more than these tests use

use serde_json::{Value, json};

include!("common/glitchtip.rs");

#[tokio::test]
async fn a_project_made_for_a_test_receives_what_is_posted_to_its_dsn_and_no_other_does() {
    let tracker = Glitchtip::from_env();
    let mine = tracker.project().await;
    let theirs = tracker.project().await;
    assert_ne!(mine.dsn, theirs.dsn);
    assert!(
        tracker.events(&mine).await.is_empty(),
        "a new project is empty"
    );

    let message = format!("the harness check {}", uuid::Uuid::new_v4());
    assert_eq!(mine.post_event(&message).await, reqwest::StatusCode::OK);

    let events = tracker.wait_for_events(&mine, 1, 20).await;
    assert_eq!(
        events.len(),
        1,
        "the report never became readable: {events:?}"
    );
    assert!(
        events[0].to_string().contains(&message),
        "the event doesn't hold the message: {}",
        events[0]
    );
    // The other project is another project: it saw nothing (waited for as long as it takes
    // for the first one to show, which it did)
    assert!(tracker.events(&theirs).await.is_empty());
}

/// A key that isn't the project's is refused: the ingest is the project's DSN or nothing.
#[tokio::test]
async fn a_wrong_key_is_refused_and_stores_nothing() {
    let tracker = Glitchtip::from_env();
    let project = tracker.project().await;
    let stranger = TrackerProject {
        dsn: project.dsn.replacen(
            reqwest::Url::parse(&project.dsn).unwrap().username(),
            "ffffffffffffffffffffffffffffffff",
            1,
        ),
        slug: project.slug.clone(),
    };
    assert_eq!(
        stranger.post_event("never stored").await,
        reqwest::StatusCode::FORBIDDEN
    );
    // Not an absence after an answer too early to tell: the same project takes a report with
    // its own key, and by the time that one is readable the other would have been
    assert_eq!(project.post_event("stored").await, reqwest::StatusCode::OK);
    let events = tracker.wait_for_events(&project, 1, 20).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].to_string().contains("stored"));
    assert!(!events[0].to_string().contains("never stored"));
}
