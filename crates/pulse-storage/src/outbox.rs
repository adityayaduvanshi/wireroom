//! Transactional outbox relay support.

use sqlx::{PgPool, Postgres, Transaction};

use crate::StorageError;

/// A pending outbox message.
#[derive(Debug, Clone)]
pub struct OutboxRow {
    /// Row id.
    pub id: i64,
    /// Bus subject.
    pub subject: String,
    /// Idempotency key (`Nats-Msg-Id`).
    pub msg_id: String,
    /// Encoded item.
    pub payload: serde_json::Value,
}

/// A locked batch of pending rows. Rows stay locked (other relays skip them) until
/// [`OutboxBatch::complete`] commits.
pub struct OutboxBatch {
    tx: Transaction<'static, Postgres>,
    /// The rows to relay.
    pub rows: Vec<OutboxRow>,
}

/// Locks up to `limit` pending rows, oldest first.
pub async fn claim_outbox(pool: &PgPool, limit: i64) -> Result<OutboxBatch, StorageError> {
    let mut tx = pool.begin().await?;
    let rows = sqlx::query_as!(
        OutboxRow,
        "SELECT id, subject, msg_id, payload FROM outbox
         WHERE published_at IS NULL
         ORDER BY id LIMIT $1
         FOR UPDATE SKIP LOCKED",
        limit
    )
    .fetch_all(&mut *tx)
    .await?;
    Ok(OutboxBatch { tx, rows })
}

impl OutboxBatch {
    /// Marks `published` rows as relayed, records errors for `failed`, and commits.
    pub async fn complete(
        mut self,
        published: &[i64],
        failed: &[(i64, String)],
    ) -> Result<(), StorageError> {
        if !published.is_empty() {
            sqlx::query!(
                "UPDATE outbox SET published_at = now(), attempts = attempts + 1 WHERE id = ANY($1)",
                published
            )
            .execute(&mut *self.tx)
            .await?;
        }
        for (id, error) in failed {
            sqlx::query!(
                "UPDATE outbox SET attempts = attempts + 1, last_error = left($2, 1000) WHERE id = $1",
                id,
                error
            )
            .execute(&mut *self.tx)
            .await?;
        }
        self.tx.commit().await?;
        Ok(())
    }
}

/// Number of rows not yet relayed (exported as a gauge).
pub async fn pending_count(pool: &PgPool) -> Result<i64, StorageError> {
    Ok(
        sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM outbox WHERE published_at IS NULL"#
        )
        .fetch_one(pool)
        .await?,
    )
}

/// Deletes relayed rows older than `older_than_hours`.
pub async fn prune_published(pool: &PgPool, older_than_hours: i32) -> Result<u64, StorageError> {
    Ok(sqlx::query!(
        "DELETE FROM outbox WHERE published_at < now() - make_interval(hours => $1)",
        older_than_hours
    )
    .execute(pool)
    .await?
    .rows_affected())
}
