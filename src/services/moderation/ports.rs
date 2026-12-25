use std::future::Future;

use chrono::{DateTime, Utc};
use teloxide::types::{CallbackQueryId, Chat, User};

use super::captcha::CaptchaMessage;
use super::classifier::Classification;
use super::screening::SpamCheckInput;
use crate::domain::moderation::{
    AntispamMode, Challenge, LogEntry, MemberContext, MemberRef, NewChallenge, TrustStatus,
};
use crate::errors::AppError;

type Result<T> = std::result::Result<T, AppError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ban {
    Until(DateTime<Utc>),
    /// Also removes everything the member has written.
    Forever,
}

/// Decides whether a text is spam.
pub trait SpamClassifier: Send + Sync {
    fn classify(
        &self,
        input: &SpamCheckInput,
    ) -> impl Future<Output = Result<Classification>> + Send;
}

/// What the moderation needs from Telegram.
pub trait TelegramActions: Send + Sync {
    fn is_chat_admin(&self, chat: &Chat, user: &User) -> impl Future<Output = Result<bool>> + Send;

    fn mute(
        &self,
        chat_id: i64,
        user_id: i64,
        until: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> + Send;

    fn lift_mute(&self, chat_id: i64, user_id: i64) -> impl Future<Output = Result<()>> + Send;

    fn ban(&self, chat_id: i64, user_id: i64, ban: Ban) -> impl Future<Output = Result<()>> + Send;

    /// Forbids writing on behalf of the channel.
    fn ban_channel(&self, chat_id: i64, channel_id: i64)
        -> impl Future<Output = Result<()>> + Send;

    /// Does nothing if the user is not banned.
    fn unban(&self, chat_id: i64, user_id: i64) -> impl Future<Output = Result<()>> + Send;

    fn delete_message(
        &self,
        chat_id: i64,
        message_id: i64,
    ) -> impl Future<Output = Result<()>> + Send;

    /// Returns the id of the sent message.
    fn send_captcha(
        &self,
        chat_id: i64,
        captcha: &CaptchaMessage,
    ) -> impl Future<Output = Result<i64>> + Send;

    fn answer_callback(
        &self,
        id: &CallbackQueryId,
        text: Option<&str>,
    ) -> impl Future<Output = Result<()>> + Send;
}

/// What the moderation keeps between updates.
pub trait ModerationStorage: Send + Sync {
    fn antispam_mode(
        &self,
        chat_id: i64,
    ) -> impl Future<Output = Result<Option<AntispamMode>>> + Send;

    fn set_antispam_mode(
        &self,
        chat_id: i64,
        mode: AntispamMode,
    ) -> impl Future<Output = Result<()>> + Send;

    /// `None` means the chat is not stored.
    fn member_context(
        &self,
        chat_id: i64,
        user_id: i64,
    ) -> impl Future<Output = Result<Option<MemberContext>>> + Send;

    /// Stores the user and the member as `untrusted`.
    fn save_untrusted(&self, chat_id: i64, user: &User) -> impl Future<Output = Result<()>> + Send;

    /// Stores the user and the member as trusted by an admin, without a trace of screening.
    fn save_vouched(&self, chat_id: i64, user: &User) -> impl Future<Output = Result<()>> + Send;

    /// Changes the status only if the member currently has the `from` one.
    fn change_status(
        &self,
        chat_id: i64,
        user_id: i64,
        from: TrustStatus,
        to: TrustStatus,
    ) -> impl Future<Output = Result<bool>> + Send;

    fn find_member(
        &self,
        chat_id: i64,
        member: &MemberRef,
    ) -> impl Future<Output = Result<Option<i64>>> + Send;

    /// Makes the member trusted without a trace of screening.
    fn reset_trust(&self, chat_id: i64, user_id: i64) -> impl Future<Output = Result<()>> + Send;

    fn pending_members(&self, chat_id: i64) -> impl Future<Output = Result<Vec<i64>>> + Send;

    /// Stores the user, the member as `pending_captcha`, and the challenge.
    fn open_challenge(
        &self,
        chat_id: i64,
        user: &User,
        challenge: NewChallenge,
    ) -> impl Future<Output = Result<()>> + Send;

    fn set_challenge_sent(
        &self,
        chat_id: i64,
        user_id: i64,
        message_id: Option<i64>,
        muted: bool,
    ) -> impl Future<Output = Result<()>> + Send;

    /// Atomically removes the challenge. Only the caller that gets it may act on it.
    fn claim_challenge(
        &self,
        chat_id: i64,
        user_id: i64,
        message_id: Option<i64>,
    ) -> impl Future<Output = Result<Option<Challenge>>> + Send;

    /// Same as `claim_challenge`, for any one challenge expired by `now`.
    fn claim_expired(
        &self,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<Option<Challenge>>> + Send;

    fn log(&self, entry: &LogEntry) -> impl Future<Output = Result<()>> + Send;
}
