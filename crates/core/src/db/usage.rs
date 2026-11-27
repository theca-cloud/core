//! What the usage report says about this instance: a handful of numbers, each rounded
//! into a bucket (`stats::count_bucket`, `bytes_bucket`) before it leaves the database
//! layer, so no exact figure is ever held in the report. The keys are the collector's.

use std::time::Duration;

use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::stats::{bytes_bucket, count_bucket};

const DAY: Duration = Duration::from_secs(24 * 3600);

/// The report's `counts`.
pub async fn counts(pool: &PgPool) -> sqlx::Result<Value> {
    let row = sqlx::query!(
        r#"SELECT
             (SELECT count(*) FROM account) AS "accounts!",
             (SELECT count(DISTINCT resource) FROM token
               WHERE usage IN ('session', 'app_password')
                 AND last_seen > now() - interval '30 days') AS "active!",
             (SELECT count(*) FROM organization WHERE personal_of IS NULL) AS "organizations!",
             (SELECT count(*) FROM library WHERE deleted_at IS NULL) AS "libraries!",
             (SELECT coalesce(sum(stored_size), 0)::bigint FROM chunk) AS "stored!",
             EXISTS (SELECT 1 FROM storage WHERE implementation = 'filesystem') AS "fs!",
             EXISTS (SELECT 1 FROM storage WHERE implementation = 's3') AS "s3!",
             EXISTS (SELECT 1 FROM identity_provider WHERE enabled) AS "oidc!""#
    )
    .fetch_one(pool)
    .await?;

    let mut counts = Map::new();
    counts.insert("accounts".into(), json!(count_bucket(row.accounts)));
    counts.insert(
        "accounts_active_30d".into(),
        json!(count_bucket(row.active)),
    );
    counts.insert(
        "organizations".into(),
        json!(count_bucket(row.organizations)),
    );
    counts.insert("libraries".into(), json!(count_bucket(row.libraries)));
    counts.insert("stored_bytes".into(), json!(bytes_bucket(row.stored)));
    match (row.fs, row.s3) {
        (true, true) => counts.insert("storage_kinds".into(), json!("both")),
        (true, false) => counts.insert("storage_kinds".into(), json!("fs")),
        (false, true) => counts.insert("storage_kinds".into(), json!("s3")),
        (false, false) => None,
    };
    counts.insert("oidc".into(), json!(row.oidc));
    counts.insert("clients_1d".into(), clients(pool, DAY).await?);
    counts.insert("clients_30d".into(), clients(pool, 30 * DAY).await?);
    Ok(Value::Object(counts))
}

/// The clients seen within `window`, each kind in its bucket (all four kinds, so a kind
/// nobody used says `0`).
async fn clients(pool: &PgPool, window: Duration) -> sqlx::Result<Value> {
    let seen = crate::db::account::clients_seen(pool, window).await?;
    Ok(Value::Object(
        ["web", "computer", "mobile", "other"]
            .into_iter()
            .map(|kind| {
                let n = seen.get(kind).copied().unwrap_or(0);
                (kind.to_owned(), json!(count_bucket(n)))
            })
            .collect(),
    ))
}
