use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::Instant;

use crate::domain::moderation::{MemberContext, MemberRef, TrustStatus};
use crate::errors::AppError;
use crate::metrics::{self, DbOp};

#[derive(Debug)]
struct FlatMemberWithMessage {
    pub id: i64,
    pub username: Option<String>,
    pub first_name: String,
    pub message_count: i64,
    pub last_seen_at: DateTime<Utc>,
    pub is_premium: bool,
    pub message_text: String,
    pub message_created_at: DateTime<Utc>,
}

#[derive(Debug, serde::Serialize)]
pub struct Message {
    pub text: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, serde::Serialize)]
pub struct MemberWithMessages {
    pub id: i64,
    pub username: Option<String>,
    pub first_name: String,
    pub message_count: i64,
    pub last_seen_at: DateTime<Utc>,
    pub is_premium: bool,
    pub messages: Vec<Message>,
}

pub async fn get_top_members_with_messages(
    pool: &PgPool,
    chat_id: i64,
    top_users_count: i64,
    messages_count: i64,
) -> Result<Vec<MemberWithMessages>, AppError> {
    let started = Instant::now();

    let result = sqlx::query_as!(
        FlatMemberWithMessage,
        r#"
            WITH top_users AS (
                SELECT
                    u.id,
                    u.first_name,
                    u.username,
                    u.is_premium,
                    ch.message_count,
                    ch.last_seen_at
                from chat_members ch
                INNER JOIN users u ON u.id = ch.user_id
                WHERE ch.chat_id = $1 AND u.is_bot IS NOT TRUE
                ORDER BY ch.message_count DESC
                LIMIT $2
            )
            SELECT
                tu.id AS "id!: i64",
                tu.first_name AS "first_name!: String",
                tu.username AS "username?: String",
                tu.is_premium AS "is_premium!: bool",
                tu.message_count AS "message_count!: i64",
                tu.last_seen_at AS "last_seen_at!: DateTime<Utc>",
                m.text AS "message_text!: String",
                m.created_at AS "message_created_at!: DateTime<Utc>"
            FROM top_users tu
            INNER JOIN LATERAL (
                SELECT
                    text,
                    created_at
                FROM messages
                WHERE user_id = tu.id AND chat_id = $1 AND text IS NOT NULL AND text <> ''
                ORDER BY created_at DESC
                LIMIT $3
            ) m ON TRUE
            ORDER BY tu.message_count DESC, m.created_at DESC
        "#,
        chat_id,
        top_users_count,
        messages_count,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| {
        AppError::DbError(format!(
            "select top members with messages with chat_id {} error: {}",
            chat_id, err
        ))
    })?;

    metrics::db_query(DbOp::SelectTopMembers, started.elapsed());

    Ok(flat_flat_top_users(result))
}

fn flat_flat_top_users(rows: Vec<FlatMemberWithMessage>) -> Vec<MemberWithMessages> {
    let mut result = HashMap::new();

    for row in rows {
        let entry = result.entry(row.id).or_insert_with(|| MemberWithMessages {
            id: row.id,
            message_count: row.message_count,
            is_premium: row.is_premium,
            username: row.username,
            first_name: row.first_name,
            last_seen_at: row.last_seen_at,
            messages: vec![],
        });

        entry.messages.push(Message {
            created_at: row.message_created_at,
            text: row.message_text,
        });
    }

    let mut as_vec: Vec<_> = result.into_values().collect();
    as_vec.sort_by_key(|a| Reverse(a.message_count));
    as_vec
}

/// Never touches `trust_status` and `trust_changed_at`: only the antispam flow changes them.
pub async fn upsert_chat_member(
    pool: &PgPool,
    chat_id: i64,
    user_id: i64,
    is_message: bool,
    nickname_in_chat: Option<&str>,
) -> Result<(), AppError> {
    let started = Instant::now();

    let message_count: i64 = if is_message { 1 } else { 0 };

    sqlx::query!(
        r#"
            INSERT INTO chat_members (
                chat_id,
                user_id,
                message_count,
                nickname_in_chat,
                joined_at,
                last_seen_at
            )
            VALUES ($1, $2, $3, $4, NOW(), NOW())
            ON CONFLICT (chat_id, user_id)
            DO UPDATE
            SET
                message_count = chat_members.message_count + 1,
                nickname_in_chat = EXCLUDED.nickname_in_chat,
                last_seen_at = NOW(),
                deleted_at = NULL
        "#,
        chat_id,
        user_id,
        message_count,
        nickname_in_chat
    )
    .execute(pool)
    .await
    .map_err(|err| {
        AppError::DbError(format!(
            "touch chat_member, chat_id: {}, user_id: {}, err: {}",
            chat_id, user_id, err
        ))
    })?;

    metrics::db_query(DbOp::UpsertChatMember, started.elapsed());

    Ok(())
}

/// `None` means the chat is not stored yet.
pub async fn find_context(
    pool: &PgPool,
    chat_id: i64,
    user_id: i64,
) -> Result<Option<MemberContext>, AppError> {
    let started = Instant::now();

    let row = sqlx::query!(
        r#"
            SELECT
                c.antispam_mode,
                m.trust_status AS "trust_status?",
                m.trust_changed_at
            FROM chats c
            LEFT JOIN chat_members m ON m.chat_id = c.id AND m.user_id = $2
            WHERE c.id = $1
        "#,
        chat_id,
        user_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::SelectMemberContext, started.elapsed());

    row.map(|row| {
        Ok(MemberContext {
            mode: row.antispam_mode.parse()?,
            status: row.trust_status.map(|status| status.parse()).transpose()?,
            trust_changed_at: row.trust_changed_at,
        })
    })
    .transpose()
}

pub async fn find_pending_captcha(pool: &PgPool, chat_id: i64) -> Result<Vec<i64>, AppError> {
    let started = Instant::now();

    let user_ids = sqlx::query_scalar!(
        "SELECT user_id FROM chat_members WHERE chat_id = $1 AND trust_status = 'pending_captcha'",
        chat_id,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::SelectPendingMembers, started.elapsed());

    Ok(user_ids)
}

/// Stores a member with the given status. The user must be stored already. `screened` is
/// false when the status does not come from the screening: `trust_changed_at` is then NULL.
pub async fn upsert_trust_status(
    pool: &PgPool,
    chat_id: i64,
    user_id: i64,
    status: TrustStatus,
    screened: bool,
) -> Result<(), AppError> {
    let started = Instant::now();

    sqlx::query!(
        r#"
            INSERT INTO chat_members (chat_id, user_id, trust_status, trust_changed_at)
            VALUES ($1, $2, $3, CASE WHEN $4::BOOLEAN THEN NOW() END)
            ON CONFLICT (chat_id, user_id)
            DO UPDATE
            SET
                trust_status = EXCLUDED.trust_status,
                trust_changed_at = EXCLUDED.trust_changed_at,
                deleted_at = NULL
        "#,
        chat_id,
        user_id,
        status.as_str(),
        screened,
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::UpsertTrustStatus, started.elapsed());

    Ok(())
}

/// Moves the member from one status to another. Returns false, changing nothing, if the
/// member is not in the `from` status.
pub async fn change_trust_status(
    pool: &PgPool,
    chat_id: i64,
    user_id: i64,
    from: TrustStatus,
    to: TrustStatus,
) -> Result<bool, AppError> {
    let started = Instant::now();

    let result = sqlx::query!(
        r#"
            UPDATE chat_members
            SET trust_status = $4, trust_changed_at = NOW()
            WHERE chat_id = $1 AND user_id = $2 AND trust_status = $3
        "#,
        chat_id,
        user_id,
        from.as_str(),
        to.as_str(),
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::UpdateTrustStatus, started.elapsed());

    Ok(result.rows_affected() > 0)
}

/// Finds a member of the chat. Of several users who had the same name at different times,
/// a banned one is preferred.
pub async fn find_user_id(
    pool: &PgPool,
    chat_id: i64,
    member: &MemberRef,
) -> Result<Option<i64>, AppError> {
    let started = Instant::now();

    let (id, username) = match member {
        MemberRef::Id(id) => (Some(*id), None),
        MemberRef::Username(username) => (None, Some(username.as_str())),
    };
    let user_id = sqlx::query_scalar!(
        r#"
            SELECT m.user_id
            FROM chat_members m
            INNER JOIN users u ON u.id = m.user_id
            WHERE
                m.chat_id = $1
                AND (m.user_id = $2 OR LOWER(u.username) = LOWER($3))
            ORDER BY (m.trust_status = 'banned') DESC, m.last_seen_at DESC
            LIMIT 1
        "#,
        chat_id,
        id,
        username,
    )
    .fetch_optional(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::SelectMember, started.elapsed());

    Ok(user_id)
}

/// Makes the member trusted as if they had never been screened.
pub async fn reset_trust_status(pool: &PgPool, chat_id: i64, user_id: i64) -> Result<(), AppError> {
    let started = Instant::now();

    sqlx::query!(
        r#"
            UPDATE chat_members
            SET trust_status = 'trusted', trust_changed_at = NULL
            WHERE chat_id = $1 AND user_id = $2
        "#,
        chat_id,
        user_id,
    )
    .execute(pool)
    .await
    .map_err(|err| AppError::DbError(err.to_string()))?;

    metrics::db_query(DbOp::ResetTrustStatus, started.elapsed());

    Ok(())
}
