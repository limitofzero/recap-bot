use std::time::Instant;

use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::domain::moderation::{Challenge, NewChallenge};
use crate::errors::AppError;
use crate::metrics::{self, DbOp};

struct ChallengeRow {
    chat_id: i64,
    user_id: i64,
    answer: i32,
    message_id: Option<i64>,
    muted: bool,
    antispam_mode: String,
    chat_enabled: bool,
}

impl TryFrom<ChallengeRow> for Challenge {
    type Error = AppError;

    fn try_from(row: ChallengeRow) -> Result<Self, Self::Error> {
        Ok(Self {
            chat_id: row.chat_id,
            user_id: row.user_id,
            answer: row.answer,
            message_id: row.message_id,
            muted: row.muted,
            mode: row.antispam_mode.parse()?,
            chat_enabled: row.chat_enabled,
        })
    }
}

/// Stores the challenge and marks the member as `pending_captcha` in one statement, so
/// neither exists without the other. The user must be stored already.
pub async fn open(
    pool: &PgPool,
    chat_id: i64,
    user_id: i64,
    challenge: NewChallenge,
) -> Result<(), AppError> {
    let started = Instant::now();

    sqlx::query!(
        r#"
            WITH member AS (
                INSERT INTO chat_members (chat_id, user_id, trust_status, trust_changed_at)
                VALUES ($1, $2, 'pending_captcha', NOW())
                ON CONFLICT (chat_id, user_id)
                DO UPDATE
                SET
                    trust_status = EXCLUDED.trust_status,
                    trust_changed_at = EXCLUDED.trust_changed_at,
                    deleted_at = NULL
            )
            INSERT INTO join_challenges (chat_id, user_id, answer, expires_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (chat_id, user_id)
            DO UPDATE
            SET
                answer = EXCLUDED.answer,
                message_id = NULL,
                muted = FALSE,
                expires_at = EXCLUDED.expires_at,
                created_at = NOW()
        "#,
        chat_id,
        user_id,
        challenge.answer,
        challenge.expires_at,
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::InsertChallenge, started.elapsed());

    Ok(())
}

pub async fn set_sent(
    pool: &PgPool,
    chat_id: i64,
    user_id: i64,
    message_id: Option<i64>,
    muted: bool,
) -> Result<(), AppError> {
    let started = Instant::now();

    sqlx::query!(
        r#"
            UPDATE join_challenges
            SET message_id = $3, muted = $4
            WHERE chat_id = $1 AND user_id = $2
        "#,
        chat_id,
        user_id,
        message_id,
        muted,
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::UpdateChallenge, started.elapsed());

    Ok(())
}

/// Atomically removes the challenge; only one of concurrent callers gets it. With
/// `message_id` given, a challenge known to belong to another message is left alone.
pub async fn claim(
    pool: &PgPool,
    chat_id: i64,
    user_id: i64,
    message_id: Option<i64>,
) -> Result<Option<Challenge>, AppError> {
    let started = Instant::now();

    let row = sqlx::query_as!(
        ChallengeRow,
        r#"
            DELETE FROM join_challenges j
            USING chats c
            WHERE
                c.id = j.chat_id
                AND j.chat_id = $1
                AND j.user_id = $2
                AND ($3::BIGINT IS NULL OR j.message_id IS NULL OR j.message_id = $3)
            RETURNING
                j.chat_id,
                j.user_id,
                j.answer,
                j.message_id,
                j.muted,
                c.antispam_mode,
                c.enabled AS chat_enabled
        "#,
        chat_id,
        user_id,
        message_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::DeleteChallenge, started.elapsed());

    row.map(Challenge::try_from).transpose()
}

/// Atomically removes the oldest challenge that has expired by `now`. One at a time, so
/// a restart in the middle of a sweep loses at most one.
pub async fn claim_expired(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Option<Challenge>, AppError> {
    let started = Instant::now();

    let row = sqlx::query_as!(
        ChallengeRow,
        r#"
            WITH expired AS MATERIALIZED (
                SELECT chat_id, user_id
                FROM join_challenges
                WHERE expires_at <= $1
                ORDER BY expires_at
                LIMIT 1
                FOR UPDATE SKIP LOCKED
            )
            DELETE FROM join_challenges j
            USING expired e, chats c
            WHERE j.chat_id = e.chat_id AND j.user_id = e.user_id AND c.id = j.chat_id
            RETURNING
                j.chat_id,
                j.user_id,
                j.answer,
                j.message_id,
                j.muted,
                c.antispam_mode,
                c.enabled AS chat_enabled
        "#,
        now,
    )
    .fetch_optional(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::DeleteChallenge, started.elapsed());

    row.map(Challenge::try_from).transpose()
}
