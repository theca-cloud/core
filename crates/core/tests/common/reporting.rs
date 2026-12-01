// What the tests of the error reports share: `include!`d after the harness (and after the
// tracker's, for the tests that send), with no `use` of its own.

/// The switch and the id the SDK reads are the process's: the tests that send take turns.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The admin settings call, as account 1 (made an instance admin).
async fn admin(w: &World, state: AppState) -> Client {
    w.sql("UPDATE account SET instance_admin = true WHERE pk = 1")
        .await;
    w.as_user_on(router(state), 1).await
}

/// Makes the instance's error id a day old.
async fn age(pool: &PgPool) {
    sqlx::query("UPDATE error_reporter SET created_at = now() - interval '25 hours'")
        .execute(pool)
        .await
        .unwrap();
}

/// A text no other test's events hold.
fn marker() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Sends what a client holds now (it sends from a thread of its own).
fn flush_client(client: &sentry::Client) {
    assert!(
        client.flush(Some(std::time::Duration::from_secs(15))),
        "the SDK didn't flush"
    );
}
