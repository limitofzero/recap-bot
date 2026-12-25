use chrono::{DateTime, Utc};
use sqlx::PgPool;
use teloxide::types::User;

use super::ports::ModerationStorage;
use crate::domain::moderation::{
    AntispamMode, Challenge, LogEntry, MemberContext, MemberRef, NewChallenge, TrustStatus,
};
use crate::errors::AppError;
use crate::repositories::{chat_members, chats, join_challenges, moderation_log, users};

pub struct PgStorage {
    pool: PgPool,
}

impl PgStorage {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Members and challenges reference `users`, and a joiner may be new to the bot.
    async fn save_user(&self, user: &User) -> Result<(), AppError> {
        users::upsert_user(
            &self.pool,
            user.id.0 as i64,
            &user.first_name,
            user.last_name.as_deref(),
            user.is_bot,
            user.username.as_deref(),
            user.is_premium,
        )
        .await
    }
}

impl ModerationStorage for PgStorage {
    async fn antispam_mode(&self, chat_id: i64) -> Result<Option<AntispamMode>, AppError> {
        chats::find_antispam_mode(&self.pool, chat_id).await
    }

    async fn set_antispam_mode(&self, chat_id: i64, mode: AntispamMode) -> Result<(), AppError> {
        chats::update_antispam_mode(&self.pool, chat_id, mode).await
    }

    async fn member_context(
        &self,
        chat_id: i64,
        user_id: i64,
    ) -> Result<Option<MemberContext>, AppError> {
        chat_members::find_context(&self.pool, chat_id, user_id).await
    }

    async fn save_untrusted(&self, chat_id: i64, user: &User) -> Result<(), AppError> {
        self.save_user(user).await?;
        let user_id = user.id.0 as i64;
        chat_members::upsert_trust_status(
            &self.pool,
            chat_id,
            user_id,
            TrustStatus::Untrusted,
            true,
        )
        .await
    }

    async fn save_vouched(&self, chat_id: i64, user: &User) -> Result<(), AppError> {
        self.save_user(user).await?;
        let user_id = user.id.0 as i64;
        chat_members::upsert_trust_status(&self.pool, chat_id, user_id, TrustStatus::Trusted, false)
            .await
    }

    async fn change_status(
        &self,
        chat_id: i64,
        user_id: i64,
        from: TrustStatus,
        to: TrustStatus,
    ) -> Result<bool, AppError> {
        chat_members::change_trust_status(&self.pool, chat_id, user_id, from, to).await
    }

    async fn find_member(&self, chat_id: i64, member: &MemberRef) -> Result<Option<i64>, AppError> {
        chat_members::find_user_id(&self.pool, chat_id, member).await
    }

    async fn reset_trust(&self, chat_id: i64, user_id: i64) -> Result<(), AppError> {
        chat_members::reset_trust_status(&self.pool, chat_id, user_id).await
    }

    async fn pending_members(&self, chat_id: i64) -> Result<Vec<i64>, AppError> {
        chat_members::find_pending_captcha(&self.pool, chat_id).await
    }

    async fn open_challenge(
        &self,
        chat_id: i64,
        user: &User,
        challenge: NewChallenge,
    ) -> Result<(), AppError> {
        self.save_user(user).await?;
        join_challenges::open(&self.pool, chat_id, user.id.0 as i64, challenge).await
    }

    async fn set_challenge_sent(
        &self,
        chat_id: i64,
        user_id: i64,
        message_id: Option<i64>,
        muted: bool,
    ) -> Result<(), AppError> {
        join_challenges::set_sent(&self.pool, chat_id, user_id, message_id, muted).await
    }

    async fn claim_challenge(
        &self,
        chat_id: i64,
        user_id: i64,
        message_id: Option<i64>,
    ) -> Result<Option<Challenge>, AppError> {
        join_challenges::claim(&self.pool, chat_id, user_id, message_id).await
    }

    async fn claim_expired(&self, now: DateTime<Utc>) -> Result<Option<Challenge>, AppError> {
        join_challenges::claim_expired(&self.pool, now).await
    }

    async fn log(&self, entry: &LogEntry) -> Result<(), AppError> {
        moderation_log::insert(&self.pool, entry).await
    }
}
