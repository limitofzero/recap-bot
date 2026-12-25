//! Antispam: screening of members who join a chat where it is switched on.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use teloxide::types::{CallbackQuery, ChatId, ChatMemberUpdated, Message, User};
use tokio_util::sync::CancellationToken;

use crate::domain::moderation::{
    AntispamMode, Challenge, LogEntry, MemberContext, MemberRef, ModerationAction, NewChallenge,
    TrustStatus,
};
use crate::errors::AppError;
use crate::metrics;

use captcha::{Captcha, CAPTCHA_TTL_MINUTES};
use decisions::{JoinDecision, MemberChange, MessageDecision, Resolution};
use ports::{Ban, ModerationStorage, SpamClassifier, TelegramActions};
use screening::{Content, Effect, SpamCheckInput, Subject, Verdict};

mod captcha;
mod classifier;
mod decisions;
mod pg_storage;
mod ports;
mod screening;
pub mod sweeper;
mod telegram;
#[cfg(test)]
mod tests;

pub use classifier::AiClassifier;
pub use pg_storage::PgStorage;
pub use telegram::TeloxideActions;

/// The service as it runs in production.
pub type Moderation = ModerationService<TeloxideActions, PgStorage, AiClassifier>;

/// The mute and the kick ban end on their own a bit later, so a failed or lost request
/// to lift them does not lock a person out for good.
const RESTRICTION_MARGIN_MINUTES: i64 = 2;

/// Updates of one chat are handled one by one, so a hung provider stalls the whole chat.
const CLASSIFIER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

const MAX_LOGGED_TEXT_CHARS: usize = 1000;
const MAX_LOGGED_REASON_CHARS: usize = 200;

const NOT_FOR_YOU: &str = "Эта проверка не для вас.";
const ALREADY_FINISHED: &str = "Проверка уже завершена.";
const PASSED: &str = "Верно, добро пожаловать!";
const FAILED: &str = "Неверно. Можно зайти в чат заново и попробовать ещё раз.";
const TRY_AGAIN: &str = "Не получилось проверить ответ, попробуйте ещё раз.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageVerdict {
    /// Handle the message as usual.
    Continue,
    /// The message is already dealt with: do not save or handle it.
    Handled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnbanOutcome {
    Done,
    NotFound,
    /// The member is trusted again, but Telegram still has the ban.
    TelegramFailed,
}

/// Who an action is about; the mode is for the log.
#[derive(Debug, Clone, Copy)]
struct Target {
    chat_id: i64,
    user_id: i64,
    mode: AntispamMode,
}

impl From<&Challenge> for Target {
    fn from(challenge: &Challenge) -> Self {
        Self {
            chat_id: challenge.chat_id,
            user_id: challenge.user_id,
            mode: challenge.mode,
        }
    }
}

impl Target {
    fn entry(&self, action: ModerationAction) -> LogEntry {
        LogEntry::new(self.chat_id, self.user_id, action, self.mode)
    }

    /// Restricting and unbanning do not exist in basic groups.
    fn is_basic_group(&self) -> bool {
        ChatId(self.chat_id).is_group()
    }
}

pub struct ModerationService<T, S, C> {
    telegram: T,
    storage: S,
    classifier: C,
    classifier_timeout: std::time::Duration,
    /// The last album of each chat whose captioned part is on hold. The other parts come as
    /// separate messages without a text and must not be taken for bare pictures.
    held_albums: Mutex<HashMap<i64, String>>,
}

impl<T: TelegramActions, S: ModerationStorage, C: SpamClassifier> ModerationService<T, S, C> {
    pub fn new(telegram: T, storage: S, classifier: C) -> Self {
        Self {
            telegram,
            storage,
            classifier,
            classifier_timeout: CLASSIFIER_TIMEOUT,
            held_albums: Mutex::default(),
        }
    }

    pub async fn mode(&self, chat_id: i64) -> Result<AntispamMode, AppError> {
        let mode = self.storage.antispam_mode(chat_id).await?;
        Ok(mode.unwrap_or(AntispamMode::Off))
    }

    /// Members in the middle of a captcha are let in when `enforce` is switched off.
    pub async fn set_mode(
        &self,
        chat_id: i64,
        actor_id: i64,
        mode: AntispamMode,
    ) -> Result<(), AppError> {
        let previous = self.mode(chat_id).await?;
        if previous == mode {
            return Ok(());
        }

        self.storage.set_antispam_mode(chat_id, mode).await?;
        let entry = LogEntry::new(chat_id, actor_id, ModerationAction::ModeChanged, mode);
        self.record(entry.reason(format!("{previous} -> {mode}")))
            .await;

        if previous == AntispamMode::Enforce {
            self.release_pending(chat_id, mode).await?;
        }
        Ok(())
    }

    pub async fn on_member_update(&self, update: &ChatMemberUpdated) -> Result<(), AppError> {
        let member = &update.new_chat_member;
        let change = decisions::classify_change(&update.old_chat_member.kind, &member.kind);
        if member.user.is_bot || change == MemberChange::Other {
            return Ok(());
        }

        let target_id = (update.chat.id.0, member.user.id.0 as i64);
        let Some(context) = self
            .storage
            .member_context(target_id.0, target_id.1)
            .await?
        else {
            return Ok(());
        };
        let target = Target {
            chat_id: target_id.0,
            user_id: target_id.1,
            mode: context.mode,
        };

        match change {
            MemberChange::Joined => self.on_join(update, target, context).await,
            MemberChange::Left => self.on_left(target, context).await,
            MemberChange::Promoted => self.on_promoted(&member.user, target, context).await,
            MemberChange::Other => Ok(()),
        }
    }

    pub async fn on_callback(&self, query: &CallbackQuery) -> Result<(), AppError> {
        let click = query
            .message
            .as_ref()
            .zip(query.data.as_deref().and_then(captcha::parse_callback_data));
        let Some((message, (challenged_id, value))) = click else {
            self.answer(query, None).await;
            return Ok(());
        };
        if query.from.id.0 != challenged_id {
            self.answer(query, Some(NOT_FOR_YOU)).await;
            return Ok(());
        }

        let claimed = self
            .storage
            .claim_challenge(
                message.chat().id.0,
                challenged_id as i64,
                Some(message.id().0 as i64),
            )
            .await;
        let challenge = match claimed {
            Ok(Some(challenge)) => challenge,
            Ok(None) => {
                self.answer(query, Some(ALREADY_FINISHED)).await;
                return Ok(());
            }
            Err(err) => {
                self.answer(query, Some(TRY_AGAIN)).await;
                return Err(err);
            }
        };

        let resolution = decisions::decide_click(&challenge, value);
        let text = match resolution {
            Resolution::Admit(ModerationAction::CaptchaPassed) => PASSED,
            Resolution::Admit(_) => ALREADY_FINISHED,
            Resolution::Kick(_) => FAILED,
        };
        self.answer(query, Some(text)).await;
        self.resolve(&challenge, resolution).await;
        Ok(())
    }

    /// Ends every challenge expired by `now`.
    pub async fn sweep(
        &self,
        now: DateTime<Utc>,
        shutdown: &CancellationToken,
    ) -> Result<(), AppError> {
        while !shutdown.is_cancelled() {
            let Some(challenge) = self.storage.claim_expired(now).await? else {
                break;
            };
            self.resolve(&challenge, decisions::decide_expiry(&challenge))
                .await;
        }
        Ok(())
    }

    /// Lifts the ban and exempts the member from any further screening.
    pub async fn unban(
        &self,
        chat_id: i64,
        actor_id: i64,
        member: &MemberRef,
    ) -> Result<UnbanOutcome, AppError> {
        let Some(user_id) = self.storage.find_member(chat_id, member).await? else {
            return Ok(UnbanOutcome::NotFound);
        };
        let Some(context) = self.storage.member_context(chat_id, user_id).await? else {
            return Ok(UnbanOutcome::NotFound);
        };
        let target = Target {
            chat_id,
            user_id,
            mode: context.mode,
        };

        // An open captcha would still end in a kick.
        if let Some(challenge) = self.drop_challenge(target, context).await? {
            self.lift_mute(&challenge).await;
        }
        self.storage.reset_trust(chat_id, user_id).await?;

        let unbanned = self.telegram.unban(chat_id, user_id).await;
        let unbanned = self.check_supergroup_only(target, "unban", unbanned).await;

        let entry = target.entry(ModerationAction::Unbanned);
        self.record(entry.reason(format!("by admin {actor_id}")))
            .await;
        Ok(if unbanned || target.is_basic_group() {
            UnbanOutcome::Done
        } else {
            UnbanOutcome::TelegramFailed
        })
    }

    /// The gate every new and edited message goes through before anything else sees it.
    pub async fn check_message(&self, msg: &Message, is_edit: bool) -> MessageVerdict {
        let Some(from) = msg.from.as_ref() else {
            return MessageVerdict::Continue;
        };
        let chat_id = msg.chat.id.0;
        let from_id = from.id.0 as i64;

        let context = match self.storage.member_context(chat_id, from_id).await {
            Ok(Some(context)) => context,
            Ok(None) => return MessageVerdict::Continue,
            Err(err) => {
                // Fail closed, like the enabled-chat check.
                log::error!("antispam check failed, message is skipped (chat={chat_id}): {err}");
                return MessageVerdict::Handled;
            }
        };

        // For a channel `from` is a placeholder shared by all of them.
        let channel = screening::channel_sender(msg);
        let target = Target {
            chat_id,
            user_id: channel.map_or(from_id, |channel| channel.id.0),
            mode: context.mode,
        };
        match decisions::decide_message(context, channel.is_some(), is_edit, Utc::now()) {
            MessageDecision::Pass => MessageVerdict::Continue,
            MessageDecision::Screen(subject) => {
                self.screen_message(msg, is_edit, target, context, subject)
                    .await
            }
            MessageDecision::Delete => {
                self.delete_message(target, msg.id.0 as i64).await;
                MessageVerdict::Handled
            }
        }
    }

    async fn screen_message(
        &self,
        msg: &Message,
        is_edit: bool,
        target: Target,
        context: MemberContext,
        subject: Subject,
    ) -> MessageVerdict {
        let content = screening::content(msg);
        let verdict = match content {
            Content::Service => return MessageVerdict::Continue,
            Content::Text(text) => self.classify(msg, text, is_edit).await,
            Content::MediaOnly if self.is_held_album(msg) => Verdict::Unknown,
            Content::MediaOnly => Verdict::MediaOnly,
            Content::Other => Verdict::Unknown,
        };
        let text = match content {
            Content::Text(text) => Some(text),
            _ => None,
        };
        let source = match subject {
            Subject::Channel => "sent as a channel",
            Subject::RecentlyTrusted => "edit",
            Subject::Unvetted => "",
        };
        let entry = |action| screened_entry(target, action, msg, text, source, &verdict);

        match &verdict {
            Verdict::Suspected(_) => {
                self.remember_held_album(msg);
                self.record(entry(ModerationAction::SpamSuspected)).await;
            }
            Verdict::ClassifierFailed(_) => {
                self.remember_held_album(msg);
                // The error may quote the message, so it goes only to the moderation log.
                log::warn!("antispam: classifier failed (chat={})", target.chat_id);
                self.record(entry(ModerationAction::ClassifierError)).await;
            }
            _ => {}
        }

        let (banned, detected) = match verdict {
            Verdict::MediaOnly => (
                ModerationAction::MediaBanned,
                ModerationAction::MediaDetected,
            ),
            _ => (ModerationAction::SpamBanned, ModerationAction::SpamDetected),
        };
        match screening::decide_effect(target.mode, subject, &verdict) {
            Effect::Pass => MessageVerdict::Continue,
            Effect::Hold => MessageVerdict::Handled,
            Effect::Trust => {
                self.set_status(target, context, TrustStatus::Trusted).await;
                self.record(entry(ModerationAction::MarkedTrusted)).await;
                MessageVerdict::Continue
            }
            Effect::Report => {
                self.record(entry(detected)).await;
                MessageVerdict::Continue
            }
            Effect::ReportAndTrust => {
                self.record(entry(detected)).await;
                self.set_status(target, context, TrustStatus::Trusted).await;
                MessageVerdict::Continue
            }
            Effect::Ban => {
                self.delete_message(target, msg.id.0 as i64).await;
                if self.ban_forever(target, subject).await {
                    if subject != Subject::Channel {
                        self.set_status(target, context, TrustStatus::Banned).await;
                    }
                    self.record(entry(banned)).await;
                } else {
                    // Keeps the evidence: the message itself is gone.
                    self.record(entry(detected)).await;
                }
                MessageVerdict::Handled
            }
        }
    }

    async fn classify(&self, msg: &Message, text: &str, is_edit: bool) -> Verdict {
        let input = SpamCheckInput::new(msg, text, is_edit);
        let answer =
            tokio::time::timeout(self.classifier_timeout, self.classifier.classify(&input))
                .await
                .unwrap_or_else(|_| Err(AppError::AiResponse("timeout".to_string())));
        screening::judge(answer)
    }

    async fn ban_forever(&self, target: Target, subject: Subject) -> bool {
        let result = if subject == Subject::Channel {
            self.telegram
                .ban_channel(target.chat_id, target.user_id)
                .await
        } else {
            self.telegram
                .ban(target.chat_id, target.user_id, Ban::Forever)
                .await
        };
        self.check(target, "ban", result).await.is_some()
    }

    /// Only a stored member can be screened, so there is always a status to change.
    async fn set_status(&self, target: Target, context: MemberContext, to: TrustStatus) {
        let from = context.status.unwrap_or(TrustStatus::Trusted);
        let changed = self
            .storage
            .change_status(target.chat_id, target.user_id, from, to)
            .await;
        log_storage_error("change trust status", changed);
    }

    fn remember_held_album(&self, msg: &Message) {
        if let Some(album) = msg.media_group_id() {
            let mut held = self
                .held_albums
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            held.insert(msg.chat.id.0, album.0.clone());
        }
    }

    fn is_held_album(&self, msg: &Message) -> bool {
        let held = self
            .held_albums
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        msg.media_group_id()
            .is_some_and(|album| held.get(&msg.chat.id.0) == Some(&album.0))
    }

    async fn on_join(
        &self,
        update: &ChatMemberUpdated,
        target: Target,
        context: MemberContext,
    ) -> Result<(), AppError> {
        let user = &update.new_chat_member.user;
        // Telegram is asked about the actor only when the answer matters.
        let screened = decisions::decide_join(user.is_bot, context, false) != JoinDecision::Ignore;
        let added_by_admin =
            screened && update.from.id != user.id && self.is_actor_admin(update).await;

        let decision = decisions::decide_join(user.is_bot, context, added_by_admin);
        if decision != JoinDecision::Ignore {
            // Left over if the bot missed the member leaving.
            self.drop_challenge(target, context).await?;
        }

        match decision {
            JoinDecision::Ignore => Ok(()),
            JoinDecision::Trust => {
                self.storage.save_vouched(target.chat_id, user).await?;
                let entry = target.entry(ModerationAction::JoinTrusted);
                self.record(entry.reason(format!("added by admin {}", update.from.id)))
                    .await;
                Ok(())
            }
            JoinDecision::MarkUntrusted => {
                self.storage.save_untrusted(target.chat_id, user).await?;
                self.record(target.entry(ModerationAction::JoinUntrusted))
                    .await;
                Ok(())
            }
            JoinDecision::StartCaptcha => self.start_captcha(update, target).await,
        }
    }

    async fn on_left(&self, target: Target, context: MemberContext) -> Result<(), AppError> {
        if context.status != Some(TrustStatus::PendingCaptcha) {
            return Ok(());
        }
        // No challenge means the kick after a wrong answer or a timeout got here first.
        if self.drop_challenge(target, context).await?.is_some() {
            self.record(target.entry(ModerationAction::LeftDuringCaptcha))
                .await;
        }
        self.finish_pending(target).await;
        Ok(())
    }

    /// Someone made an admin while being screened needs no more checks.
    async fn on_promoted(
        &self,
        user: &User,
        target: Target,
        context: MemberContext,
    ) -> Result<(), AppError> {
        let known_or_off = matches!(context.status, None | Some(TrustStatus::Trusted))
            || context.mode == AntispamMode::Off;
        if known_or_off {
            return Ok(());
        }
        self.drop_challenge(target, context).await?;
        self.storage.save_vouched(target.chat_id, user).await?;
        let entry = target.entry(ModerationAction::JoinTrusted);
        self.record(entry.reason("promoted to admin")).await;
        Ok(())
    }

    async fn start_captcha(
        &self,
        update: &ChatMemberUpdated,
        target: Target,
    ) -> Result<(), AppError> {
        let member = &update.new_chat_member;
        let captcha = Captcha::generate(&mut rand::rng());
        let expires_at = Utc::now() + Duration::minutes(CAPTCHA_TTL_MINUTES);

        // Stored first: from here on the messages are deleted and the timeout works,
        // whatever happens to the requests below.
        self.storage
            .open_challenge(
                target.chat_id,
                &member.user,
                NewChallenge {
                    answer: captcha.answer(),
                    expires_at,
                },
            )
            .await?;

        let mute_until = expires_at + Duration::minutes(RESTRICTION_MARGIN_MINUTES);
        let muted = if decisions::has_own_restriction(&member.kind, mute_until) {
            false
        } else {
            let result = self
                .telegram
                .mute(target.chat_id, target.user_id, mute_until)
                .await;
            self.check_supergroup_only(target, "mute", result).await
        };

        let sent = self
            .telegram
            .send_captcha(target.chat_id, &captcha.message_for(&member.user))
            .await;
        let message_id = self.check(target, "send captcha", sent).await;

        let saved = self
            .storage
            .set_challenge_sent(target.chat_id, target.user_id, message_id, muted)
            .await;
        log_storage_error("save captcha message", saved);

        let mut entry = target.entry(ModerationAction::CaptchaStarted);
        entry.message_id = message_id;
        self.record(entry).await;
        Ok(())
    }

    /// Applies the outcome of a claimed challenge. Never stops half way: a failed step
    /// is logged and the rest is still done.
    async fn resolve(&self, challenge: &Challenge, resolution: Resolution) {
        let target = Target::from(challenge);
        if let Some(message_id) = challenge.message_id {
            self.delete_message(target, message_id).await;
        }

        match resolution {
            Resolution::Admit(action) => {
                self.finish_pending(target).await;
                self.lift_mute(challenge).await;
                self.record(target.entry(action)).await;
            }
            Resolution::Kick(action) => {
                self.record(target.entry(action)).await;
                self.kick(target).await;
            }
        }
    }

    /// Lifts only the mute set by the bot.
    async fn lift_mute(&self, challenge: &Challenge) {
        if challenge.muted {
            let lifted = self
                .telegram
                .lift_mute(challenge.chat_id, challenge.user_id)
                .await;
            self.check_supergroup_only(Target::from(challenge), "lift mute", lifted)
                .await;
        }
    }

    /// Removes the member from the chat but lets them come back.
    async fn kick(&self, target: Target) {
        let until = Utc::now() + Duration::minutes(RESTRICTION_MARGIN_MINUTES);
        let banned = self
            .telegram
            .ban(target.chat_id, target.user_id, Ban::Until(until))
            .await;
        if self.check(target, "ban", banned).await.is_none() {
            // Still in the chat: stays `pending_captcha`, so the messages keep being deleted.
            return;
        }

        // Before the unban: once it is done the person may rejoin and get a new captcha.
        self.finish_pending(target).await;
        let unbanned = self.telegram.unban(target.chat_id, target.user_id).await;
        self.check_supergroup_only(target, "unban", unbanned).await;
    }

    async fn release_pending(&self, chat_id: i64, mode: AntispamMode) -> Result<(), AppError> {
        for user_id in self.storage.pending_members(chat_id).await? {
            let claimed = self.storage.claim_challenge(chat_id, user_id, None).await?;
            let target = Target {
                chat_id,
                user_id,
                mode,
            };
            match claimed {
                Some(challenge) => {
                    let resolution = Resolution::Admit(ModerationAction::CaptchaCancelled);
                    self.resolve(&challenge, resolution).await;
                }
                // Stuck after a failed kick.
                None => self.finish_pending(target).await,
            }
        }
        Ok(())
    }

    /// Removes an open captcha of the member, if any, together with its message.
    async fn drop_challenge(
        &self,
        target: Target,
        context: MemberContext,
    ) -> Result<Option<Challenge>, AppError> {
        if context.status != Some(TrustStatus::PendingCaptcha) {
            return Ok(None);
        }
        let claimed = self
            .storage
            .claim_challenge(target.chat_id, target.user_id, None)
            .await?;
        if let Some(message_id) = claimed.as_ref().and_then(|challenge| challenge.message_id) {
            self.delete_message(target, message_id).await;
        }
        Ok(claimed)
    }

    /// `untrusted` is right after a kick or a leave too: it blocks nothing, and the next
    /// join is screened again.
    async fn finish_pending(&self, target: Target) {
        let changed = self
            .storage
            .change_status(
                target.chat_id,
                target.user_id,
                TrustStatus::PendingCaptcha,
                TrustStatus::Untrusted,
            )
            .await;
        log_storage_error("change trust status", changed);
    }

    async fn is_actor_admin(&self, update: &ChatMemberUpdated) -> bool {
        match self
            .telegram
            .is_chat_admin(&update.chat, &update.from)
            .await
        {
            Ok(is_admin) => is_admin,
            Err(err) => {
                log::warn!(
                    "failed to check who added a member, screening them (chat={}): {err}",
                    update.chat.id
                );
                false
            }
        }
    }

    async fn delete_message(&self, target: Target, message_id: i64) {
        let deleted = self
            .telegram
            .delete_message(target.chat_id, message_id)
            .await;
        self.check(target, "delete message", deleted).await;
    }

    async fn answer(&self, query: &CallbackQuery, text: Option<&str>) {
        if let Err(err) = self.telegram.answer_callback(&query.id, text).await {
            log::warn!("failed to answer a callback query: {err}");
        }
    }

    /// Records a failed Telegram request and carries on.
    async fn check<V>(&self, target: Target, what: &str, result: Result<V, AppError>) -> Option<V> {
        match result {
            Ok(value) => Some(value),
            Err(err) => {
                log::warn!(
                    "antispam: {what} failed (chat={}, user={}): {err}",
                    target.chat_id,
                    target.user_id
                );
                let entry = target.entry(ModerationAction::ActionFailed);
                self.record(entry.reason(format!("{what}: {err}"))).await;
                None
            }
        }
    }

    /// Same as `check`, but a failure in a basic group is expected and not recorded.
    async fn check_supergroup_only(
        &self,
        target: Target,
        what: &str,
        result: Result<(), AppError>,
    ) -> bool {
        match result {
            Err(err) if target.is_basic_group() => {
                log::debug!(
                    "antispam: {what} is not available in a basic group (chat={}): {err}",
                    target.chat_id
                );
                false
            }
            result => self.check(target, what, result).await.is_some(),
        }
    }

    async fn record(&self, entry: LogEntry) {
        log::info!(
            "antispam: {} (chat={}, user={}, mode={})",
            entry.action.as_str(),
            entry.chat_id,
            entry.user_id,
            entry.mode
        );
        metrics::moderation_action(entry.action);
        log_storage_error("write moderation log", self.storage.log(&entry).await);
    }
}

/// A log entry about a screened message. `source` tells apart what is not a plain message
/// of a newcomer.
fn screened_entry(
    target: Target,
    action: ModerationAction,
    msg: &Message,
    text: Option<&str>,
    source: &str,
    verdict: &Verdict,
) -> LogEntry {
    let mut entry = target.entry(action);
    entry.message_id = Some(msg.id.0 as i64);
    // A clean message is saved by the usual pipeline, no need for a copy.
    if matches!(verdict, Verdict::Spam(_) | Verdict::Suspected(_)) {
        entry.message_text =
            text.map(|text| screening::truncate(text, MAX_LOGGED_TEXT_CHARS).to_string());
    }

    let reason = match verdict {
        Verdict::Clean(answer) | Verdict::Spam(answer) | Verdict::Suspected(answer) => {
            entry.confidence = Some(answer.confidence as f32);
            screening::truncate(&answer.reason, MAX_LOGGED_REASON_CHARS).to_string()
        }
        Verdict::MediaOnly => "media without text".to_string(),
        // Already bounded by the client.
        Verdict::ClassifierFailed(err) => err.to_string(),
        Verdict::Unknown => String::new(),
    };
    entry.reason(match source {
        "" => reason,
        source => format!("{source}: {reason}"),
    })
}

fn log_storage_error<V>(what: &str, result: Result<V, AppError>) {
    if let Err(err) = result {
        log::error!("antispam: failed to {what}: {err}");
    }
}
