//! End to end: the real `theca-server` binary and the real client engine. An app that
//! gives its name to the engine (`Client::with_user_agent`) is counted by the server as
//! that kind of client; one that doesn't, or a script, is not.

include!("common/server.rs");

use reqwest::Method;
use serde_json::json;
use sqlx::PgPool;
use theca_client::Client;
use theca_common::api;

/// Starts `theca-server` on the test's database, with an open setup.
async fn start(pool: &PgPool) -> Server {
    let database = pool
        .connect_options()
        .get_database()
        .expect("a test database")
        .to_owned();
    start_server(&database_url(&database), tempfile::tempdir().unwrap(), true).await
}

async fn client_of(pool: &PgPool, name: &str) -> Option<String> {
    sqlx::query_scalar("SELECT client FROM token WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn an_app_that_names_itself_is_counted_as_that_kind_of_client(pool: PgPool) {
    let server = start(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let mut admin = Client::new(&server.url).unwrap();
    let setup: api::Setup = serde_json::from_value(json!({
        "admin_email": "admin@test.theca",
        "admin_password": "a long password",
        "organization": "Acme",
        "storages": [{ "name": "main", "implementation": "filesystem", "path": dir.path() }],
    }))
    .unwrap();
    admin.setup(&setup, None).await.unwrap();

    let mut passwords = Vec::new();
    for name in ["computer app", "mobile app", "plain engine", "curl"] {
        let created: api::NewAppPassword = admin
            .call(
                Method::POST,
                "/api/v1/auth/app-passwords",
                Some(&json!({ "name": name })),
            )
            .await
            .unwrap();
        assert_eq!(
            client_of(&pool, name).await,
            None,
            "{name} before its first use"
        );
        passwords.push(created.password);
    }
    let engine = || Client::new(&server.url).unwrap();
    let clients = [
        engine()
            .with_user_agent("theca-computer", "1.5.0")
            .with_token(&passwords[0]),
        engine()
            .with_user_agent("theca-mobile", "0.1.0")
            .with_token(&passwords[1]),
        // An engine whose app said nothing, and a script: no kind.
        engine().with_token(&passwords[2]),
        engine()
            .with_user_agent("curl", "8.5.0")
            .with_token(&passwords[3]),
    ];
    for client in &clients {
        client
            .call::<serde_json::Value>(Method::GET, "/api/v1/libraries", None::<&()>)
            .await
            .unwrap();
    }
    assert_eq!(
        client_of(&pool, "computer app").await.as_deref(),
        Some("computer")
    );
    assert_eq!(
        client_of(&pool, "mobile app").await.as_deref(),
        Some("mobile")
    );
    assert_eq!(client_of(&pool, "plain engine").await, None);
    assert_eq!(client_of(&pool, "curl").await, None);

    // The admin's own session, opened by the engine in the same process: a web client
    // (a session is, whatever its agent).
    let sessions: Vec<Option<String>> =
        sqlx::query_scalar("SELECT client FROM token WHERE usage = 'session'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(sessions, [Some("web".to_owned())]);
}
