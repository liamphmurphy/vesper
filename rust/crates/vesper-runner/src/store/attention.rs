//! Port of the sqlc queries in `server/internal/store/queries/attention.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc

use sqlx::PgExecutor;
use uuid::Uuid;

/// `ReadInboxItem` (`attention.sql`).
pub async fn read_inbox_item<'e>(
    db: impl PgExecutor<'e>,
    user_id: Uuid,
    item_id: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO inbox_reads (user_id,item_id,read_at) VALUES ($1,$2,clock_timestamp())
ON CONFLICT (user_id,item_id) DO UPDATE SET read_at=clock_timestamp()"#,
    )
    .bind(user_id)
    .bind(item_id)
    .execute(db)
    .await?;
    Ok(())
}
