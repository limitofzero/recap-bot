use std::time::Instant;

use sqlx::PgPool;

use crate::domain::moderation::AntispamMode;
use crate::errors::AppError;
use crate::metrics::{self, DbOp};

/// Never touches `enabled`: only the owner switches chats on and off.
pub async fn upsert(pool: &PgPool, chat_id: i64, title: &str) -> Result<(), AppError> {
    let started = Instant::now();

    sqlx::query!(
        r#"
            INSERT INTO chats (id, title)
            VALUES ($1, $2)
            ON CONFLICT (id) DO UPDATE SET title = EXCLUDED.title
            WHERE chats.title IS DISTINCT FROM EXCLUDED.title
        "#,
        chat_id,
        title,
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::InsertChatError(chat_id, err.to_string()))?;

    metrics::db_query(DbOp::InsertChat, started.elapsed());

    Ok(())
}

/// `None` means the chat is not stored yet.
pub async fn find_enabled(pool: &PgPool, chat_id: i64) -> Result<Option<bool>, AppError> {
    let started = Instant::now();

    let enabled = sqlx::query_scalar!("SELECT enabled FROM chats WHERE id = $1", chat_id)
        .fetch_optional(pool)
        .await
        .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::SelectChatEnabled, started.elapsed());

    Ok(enabled)
}

/// Stores a new chat with `enabled` left at its default; an existing row is kept as is.
pub async fn insert_if_absent(pool: &PgPool, chat_id: i64, title: &str) -> Result<(), AppError> {
    let started = Instant::now();

    sqlx::query!(
        r#"
            INSERT INTO chats (id, title)
            VALUES ($1, $2)
            ON CONFLICT (id) DO NOTHING
        "#,
        chat_id,
        title,
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::InsertChatError(chat_id, err.to_string()))?;

    metrics::db_query(DbOp::InsertChat, started.elapsed());

    Ok(())
}

/// `None` means the chat is not stored yet.
pub async fn find_antispam_mode(
    pool: &PgPool,
    chat_id: i64,
) -> Result<Option<AntispamMode>, AppError> {
    let started = Instant::now();

    let mode = sqlx::query_scalar!("SELECT antispam_mode FROM chats WHERE id = $1", chat_id)
        .fetch_optional(pool)
        .await
        .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::SelectAntispamMode, started.elapsed());

    mode.map(|mode| mode.parse()).transpose()
}

pub async fn update_antispam_mode(
    pool: &PgPool,
    chat_id: i64,
    mode: AntispamMode,
) -> Result<(), AppError> {
    let started = Instant::now();

    sqlx::query!(
        "UPDATE chats SET antispam_mode = $2 WHERE id = $1",
        chat_id,
        mode.as_str(),
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::UpdateAntispamMode, started.elapsed());

    Ok(())
}
