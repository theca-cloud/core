//! The instance's daily update check: its last answer, and the flags of the next
//! check (stats.theca.rs counts active installations from them, without any id).

use chrono::{DateTime, Utc};
use sqlx::PgPool;

/// The last answer the collector gave.
#[derive(Debug, Clone)]
pub struct Last {
    pub checked_at: DateTime<Utc>,
    /// The newest CE it knew (none before it had read GitHub's tags).
    pub latest: Option<String>,
    pub url: Option<String>,
}

pub async fn last(pool: &PgPool) -> sqlx::Result<Option<Last>> {
    let row = sqlx::query!("SELECT checked_at, latest, url FROM update_check")
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| Last {
        checked_at: r.checked_at,
        latest: r.latest,
        url: r.url,
    }))
}

/// Which first check the next one is: `d` if the last answered check was not today
/// (UTC), `w` if not this ISO week, `m` if not this month; all three when there was
/// none. A check that failed isn't recorded, so the next one says it again.
pub async fn firsts(pool: &PgPool) -> sqlx::Result<String> {
    sqlx::query_scalar!(
        r#"SELECT concat(
               CASE WHEN c.checked_at IS NULL OR date_trunc('day', c.checked_at AT TIME ZONE 'UTC')
                         < date_trunc('day', now() AT TIME ZONE 'UTC') THEN 'd' END,
               CASE WHEN c.checked_at IS NULL OR date_trunc('week', c.checked_at AT TIME ZONE 'UTC')
                         < date_trunc('week', now() AT TIME ZONE 'UTC') THEN 'w' END,
               CASE WHEN c.checked_at IS NULL OR date_trunc('month', c.checked_at AT TIME ZONE 'UTC')
                         < date_trunc('month', now() AT TIME ZONE 'UTC') THEN 'm' END
           ) AS "firsts!"
           FROM (SELECT 1) AS one LEFT JOIN update_check c ON true"#
    )
    .fetch_one(pool)
    .await
}

/// Records an answer, now.
pub async fn record(pool: &PgPool, latest: Option<&str>, url: &str) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO update_check (checked_at, latest, url) VALUES (now(), $1, $2)
         ON CONFLICT ((true)) DO UPDATE
         SET checked_at = now(), latest = EXCLUDED.latest, url = EXCLUDED.url",
        latest,
        url
    )
    .execute(pool)
    .await?;
    Ok(())
}
