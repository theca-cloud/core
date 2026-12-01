//! This instance's id for its error reports (see the `error_reporter` table): made when
//! they are on and there is none, gone when they are turned off.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

/// The row, as the reports need it.
#[derive(Debug)]
pub struct ErrorReporter {
    pub uuid: Uuid,
    /// When it was made: a new instance reports nothing on its first day, so its admin can
    /// turn the reports off after reading the notes, before any leaves.
    pub created_at: DateTime<Utc>,
}

/// The row, made if there is none.
pub async fn ensure(pool: &PgPool) -> sqlx::Result<ErrorReporter> {
    sqlx::query!("INSERT INTO error_reporter DEFAULT VALUES ON CONFLICT DO NOTHING")
        .execute(pool)
        .await?;
    sqlx::query_as!(ErrorReporter, "SELECT uuid, created_at FROM error_reporter")
        .fetch_one(pool)
        .await
}

/// Deletes the row. Nothing is asked of the tracker: what it holds expires there.
pub async fn forget(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query!("DELETE FROM error_reporter")
        .execute(pool)
        .await?;
    Ok(())
}
