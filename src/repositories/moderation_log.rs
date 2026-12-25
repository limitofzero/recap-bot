use std::time::Instant;

use sqlx::PgPool;

use crate::domain::moderation::LogEntry;
use crate::errors::AppError;
use crate::metrics::{self, DbOp};

pub async fn insert(pool: &PgPool, entry: &LogEntry) -> Result<(), AppError> {
    let started = Instant::now();

    sqlx::query!(
        r#"
            INSERT INTO moderation_log (
                chat_id,
                user_id,
                action,
                mode,
                reason,
                confidence,
                message_id,
                message_text
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
        entry.chat_id,
        entry.user_id,
        entry.action.as_str(),
        entry.mode.as_str(),
        entry.reason,
        entry.confidence,
        entry.message_id,
        entry.message_text,
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::InsertModerationLog, started.elapsed());

    Ok(())
}
