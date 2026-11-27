//! This instance's id for its usage reports (see the `installation` table): made when
//! the report first runs with the statistics on, gone when they are turned off.

use sqlx::PgPool;
use uuid::Uuid;

/// The row, as the report needs it.
#[derive(Debug)]
pub struct Installation {
    pub uuid: Uuid,
    /// Made at least 24 hours ago: a new instance sends nothing on its first day, so
    /// one that was tried and dropped never reaches the collector.
    pub old_enough: bool,
}

/// Held while a report is sent and while the id is erased (until the transaction is
/// dropped), so that an erasure never meets a report in flight: it waits for the report
/// to be taken, and its DELETE then removes that report too.
pub async fn lock(pool: &PgPool) -> sqlx::Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query!("SELECT pg_advisory_xact_lock(hashtext('theca usage report'))")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// The row, made if there is none.
pub async fn ensure(pool: &PgPool) -> sqlx::Result<Installation> {
    sqlx::query!("INSERT INTO installation DEFAULT VALUES ON CONFLICT DO NOTHING")
        .execute(pool)
        .await?;
    sqlx::query_as!(
        Installation,
        r#"SELECT uuid, created_at <= now() - interval '24 hours' AS "old_enough!" FROM installation"#
    )
    .fetch_one(pool)
    .await
}

/// The collector took the report.
pub async fn reported(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query!("UPDATE installation SET last_report_at = now()")
        .execute(pool)
        .await?;
    Ok(())
}

/// Deletes the row and returns its id: the one thing the collector is then asked to forget.
pub async fn take(pool: &PgPool) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar!("DELETE FROM installation RETURNING uuid")
        .fetch_optional(pool)
        .await
}
