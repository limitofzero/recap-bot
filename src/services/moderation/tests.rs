//! The flows of `ModerationService` against in-memory fakes.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde_json::{json, Value};
use teloxide::types::{CallbackQueryId, Chat};
use teloxide::{ApiError, RequestError};

use super::captcha::CaptchaMessage;
use super::classifier::Classification;
use super::*;
use AntispamMode::*;
use ModerationAction::*;
use TrustStatus::*;

const SUPERGROUP: i64 = -1_001_234_567_890;
const BASIC_GROUP: i64 = -500;
const USER: i64 = 5;
const ADMIN: i64 = 9;
const CAPTCHA_MESSAGE: i64 = 77;
const CHANNEL: i64 = -1_009_999_999_999;

#[derive(Default)]
struct FakeTelegram {
    calls: Mutex<Vec<String>>,
    captchas: Mutex<Vec<CaptchaMessage>>,
    failing: HashSet<&'static str>,
}

impl FakeTelegram {
    fn call(&self, name: &str, details: String) -> Result<(), AppError> {
        let call = format!("{name} {details}");
        self.calls.lock().unwrap().push(call.trim().to_string());
        if self.failing.contains(name) {
            return Err(RequestError::Api(ApiError::Unknown("no rights".to_string())).into());
        }
        Ok(())
    }
}

impl TelegramActions for FakeTelegram {
    async fn is_chat_admin(&self, _: &Chat, user: &User) -> Result<bool, AppError> {
        self.call("is_admin", user.id.to_string())?;
        Ok(user.id.0 as i64 == ADMIN)
    }

    async fn mute(&self, _: i64, user_id: i64, _: DateTime<Utc>) -> Result<(), AppError> {
        self.call("mute", user_id.to_string())
    }

    async fn lift_mute(&self, _: i64, user_id: i64) -> Result<(), AppError> {
        self.call("lift", user_id.to_string())
    }

    async fn ban(&self, _: i64, user_id: i64, ban: Ban) -> Result<(), AppError> {
        match ban {
            Ban::Until(_) => self.call("ban", user_id.to_string()),
            Ban::Forever => self.call("ban_forever", user_id.to_string()),
        }
    }

    async fn ban_channel(&self, _: i64, channel_id: i64) -> Result<(), AppError> {
        self.call("ban_channel", channel_id.to_string())
    }

    async fn unban(&self, _: i64, user_id: i64) -> Result<(), AppError> {
        self.call("unban", user_id.to_string())
    }

    async fn delete_message(&self, _: i64, message_id: i64) -> Result<(), AppError> {
        self.call("delete", message_id.to_string())
    }

    async fn send_captcha(&self, _: i64, captcha: &CaptchaMessage) -> Result<i64, AppError> {
        self.captchas.lock().unwrap().push(captcha.clone());
        self.call("captcha", String::new())?;
        Ok(CAPTCHA_MESSAGE)
    }

    async fn answer_callback(
        &self,
        _: &CallbackQueryId,
        text: Option<&str>,
    ) -> Result<(), AppError> {
        self.call("answer", text.unwrap_or_default().to_string())
    }
}

/// Fails when there is no answer.
#[derive(Default)]
struct FakeClassifier {
    answer: Option<Classification>,
    hangs: bool,
    inputs: Mutex<Vec<SpamCheckInput>>,
}

impl SpamClassifier for FakeClassifier {
    async fn classify(&self, input: &SpamCheckInput) -> Result<Classification, AppError> {
        self.inputs.lock().unwrap().push(input.clone());
        if self.hangs {
            std::future::pending::<()>().await;
        }
        let answer = self.answer.clone();
        answer.ok_or_else(|| AppError::AiResponse("down".to_string()))
    }
}

#[derive(Default)]
struct FakeStorage {
    mode: Mutex<Option<AntispamMode>>,
    enabled: Mutex<bool>,
    statuses: Mutex<HashMap<i64, TrustStatus>>,
    trust_changed_at: Mutex<Option<DateTime<Utc>>>,
    challenges: Mutex<HashMap<i64, (Challenge, DateTime<Utc>)>>,
    log: Mutex<Vec<LogEntry>>,
    broken: bool,
}

impl FakeStorage {
    fn set(&self, user_id: i64, status: TrustStatus, changed_at: Option<DateTime<Utc>>) {
        self.statuses.lock().unwrap().insert(user_id, status);
        *self.trust_changed_at.lock().unwrap() = changed_at;
    }

    fn claim(&self, user_id: i64) -> Option<Challenge> {
        let (mut challenge, _) = self.challenges.lock().unwrap().remove(&user_id)?;
        challenge.mode = self.mode.lock().unwrap().unwrap();
        challenge.chat_enabled = *self.enabled.lock().unwrap();
        Some(challenge)
    }
}

impl ModerationStorage for FakeStorage {
    async fn antispam_mode(&self, _: i64) -> Result<Option<AntispamMode>, AppError> {
        Ok(*self.mode.lock().unwrap())
    }

    async fn set_antispam_mode(&self, _: i64, mode: AntispamMode) -> Result<(), AppError> {
        *self.mode.lock().unwrap() = Some(mode);
        Ok(())
    }

    async fn member_context(
        &self,
        _: i64,
        user_id: i64,
    ) -> Result<Option<MemberContext>, AppError> {
        if self.broken {
            return Err(AppError::DbError("down".to_string()));
        }
        let status = self.statuses.lock().unwrap().get(&user_id).copied();
        let mode = *self.mode.lock().unwrap();
        let trust_changed_at = *self.trust_changed_at.lock().unwrap();
        Ok(mode.map(|mode| MemberContext {
            mode,
            status,
            trust_changed_at,
        }))
    }

    async fn save_untrusted(&self, _: i64, user: &User) -> Result<(), AppError> {
        self.set(user.id.0 as i64, Untrusted, Some(Utc::now()));
        Ok(())
    }

    async fn save_vouched(&self, _: i64, user: &User) -> Result<(), AppError> {
        self.set(user.id.0 as i64, Trusted, None);
        Ok(())
    }

    async fn change_status(
        &self,
        _: i64,
        user_id: i64,
        from: TrustStatus,
        to: TrustStatus,
    ) -> Result<bool, AppError> {
        let matches = self.statuses.lock().unwrap().get(&user_id) == Some(&from);
        if matches {
            self.set(user_id, to, Some(Utc::now()));
        }
        Ok(matches)
    }

    async fn find_member(&self, _: i64, member: &MemberRef) -> Result<Option<i64>, AppError> {
        let known = |id: &i64| self.statuses.lock().unwrap().contains_key(id);
        Ok(match member {
            MemberRef::Id(id) => Some(*id).filter(known),
            MemberRef::Username(_) => Some(USER).filter(known),
        })
    }

    async fn reset_trust(&self, _: i64, user_id: i64) -> Result<(), AppError> {
        self.set(user_id, Trusted, None);
        Ok(())
    }

    async fn pending_members(&self, _: i64) -> Result<Vec<i64>, AppError> {
        let statuses = self.statuses.lock().unwrap();
        let pending = statuses.iter().filter(|(_, &s)| s == PendingCaptcha);
        Ok(pending.map(|(&user_id, _)| user_id).collect())
    }

    async fn open_challenge(
        &self,
        chat_id: i64,
        user: &User,
        new: NewChallenge,
    ) -> Result<(), AppError> {
        let user_id = user.id.0 as i64;
        self.set(user_id, PendingCaptcha, Some(Utc::now()));
        let challenge = Challenge {
            chat_id,
            user_id,
            answer: new.answer,
            message_id: None,
            muted: false,
            mode: Enforce,
            chat_enabled: true,
        };
        let mut challenges = self.challenges.lock().unwrap();
        challenges.insert(user_id, (challenge, new.expires_at));
        Ok(())
    }

    async fn set_challenge_sent(
        &self,
        _: i64,
        user_id: i64,
        message_id: Option<i64>,
        muted: bool,
    ) -> Result<(), AppError> {
        if let Some((challenge, _)) = self.challenges.lock().unwrap().get_mut(&user_id) {
            challenge.message_id = message_id;
            challenge.muted = muted;
        }
        Ok(())
    }

    async fn claim_challenge(
        &self,
        _: i64,
        user_id: i64,
        message_id: Option<i64>,
    ) -> Result<Option<Challenge>, AppError> {
        let stored = self
            .challenges
            .lock()
            .unwrap()
            .get(&user_id)
            .and_then(|(challenge, _)| challenge.message_id);
        if message_id.is_some() && stored.is_some() && message_id != stored {
            return Ok(None);
        }
        Ok(self.claim(user_id))
    }

    async fn claim_expired(&self, now: DateTime<Utc>) -> Result<Option<Challenge>, AppError> {
        let expired = {
            let challenges = self.challenges.lock().unwrap();
            let mut expired = challenges.iter().filter(|(_, (_, at))| *at <= now);
            expired.next().map(|(&user_id, _)| user_id)
        };
        Ok(expired.and_then(|user_id| self.claim(user_id)))
    }

    async fn log(&self, entry: &LogEntry) -> Result<(), AppError> {
        self.log.lock().unwrap().push(entry.clone());
        Ok(())
    }
}

type Service = ModerationService<FakeTelegram, FakeStorage, FakeClassifier>;

impl Service {
    fn fake(mode: AntispamMode, status: Option<TrustStatus>) -> Self {
        let storage = FakeStorage {
            mode: Mutex::new(Some(mode)),
            enabled: Mutex::new(true),
            ..Default::default()
        };
        if let Some(status) = status {
            storage.statuses.lock().unwrap().insert(USER, status);
        }
        Self::new(FakeTelegram::default(), storage, FakeClassifier::default())
    }

    fn failing(mut self, calls: &[&'static str]) -> Self {
        self.telegram.failing = calls.iter().copied().collect();
        self
    }

    fn answering(mut self, spam: bool, confidence: f64) -> Self {
        self.classifier.answer = Some(Classification {
            spam,
            confidence,
            reason: "because".to_string(),
        });
        self
    }

    /// The member has become trusted that long ago.
    fn trusted_for(self, hours: i64) -> Self {
        let at = Utc::now() - Duration::hours(hours);
        *self.storage.trust_changed_at.lock().unwrap() = Some(at);
        self
    }

    async fn receive(&self, extra: Value) -> MessageVerdict {
        self.check_message(&user_message(extra), false).await
    }

    async fn receive_edit(&self, extra: Value) -> MessageVerdict {
        self.check_message(&user_message(extra), true).await
    }

    fn classified(&self) -> usize {
        self.classifier.inputs.lock().unwrap().len()
    }

    fn last_entry(&self) -> LogEntry {
        self.storage.log.lock().unwrap().last().unwrap().clone()
    }

    /// Telegram calls since the previous check.
    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.telegram.calls.lock().unwrap())
    }

    fn actions(&self) -> Vec<ModerationAction> {
        let log = self.storage.log.lock().unwrap();
        log.iter().map(|entry| entry.action).collect()
    }

    fn status(&self) -> Option<TrustStatus> {
        self.storage.statuses.lock().unwrap().get(&USER).copied()
    }

    fn has_challenge(&self) -> bool {
        !self.storage.challenges.lock().unwrap().is_empty()
    }

    fn answer_value(&self) -> i32 {
        self.storage.challenges.lock().unwrap()[&USER].0.answer
    }

    async fn join(&self, chat_id: i64) {
        self.update(chat_id, USER, "left", "member").await;
        // Not interesting for what happens next.
        self.calls();
    }

    async fn update(&self, chat_id: i64, actor: i64, old: &str, new: &str) {
        let update = member_update(chat_id, actor, member(old), member(new));
        self.on_member_update(&update).await.unwrap();
    }

    async fn click(&self, clicker: i64, message_id: i64, value: i32) {
        let query = callback(clicker, message_id, &format!("captcha:{USER}:{value}"));
        self.on_callback(&query).await.unwrap();
    }

    async fn sweep_at(&self, minutes_from_now: i64) {
        let now = Utc::now() + Duration::minutes(minutes_from_now);
        self.sweep(now, &CancellationToken::new()).await.unwrap();
    }
}

fn user(id: i64) -> Value {
    json!({ "id": id, "is_bot": false, "first_name": "u" })
}

fn chat(chat_id: i64) -> Value {
    let kind = if chat_id == BASIC_GROUP {
        "group"
    } else {
        "supergroup"
    };
    json!({ "id": chat_id, "type": kind, "title": "t" })
}

fn member(status: &str) -> Value {
    json!({ "user": user(USER), "status": status, "until_date": 0, "is_anonymous": false })
}

fn member_update(chat_id: i64, actor: i64, old: Value, new: Value) -> ChatMemberUpdated {
    serde_json::from_value(json!({
        "chat": chat(chat_id), "from": user(actor), "date": 0,
        "old_chat_member": old, "new_chat_member": new,
    }))
    .unwrap()
}

fn message(from: i64, message_id: i64) -> Value {
    json!({
        "message_id": message_id, "date": 1, "chat": chat(SUPERGROUP),
        "from": user(from), "text": "hi",
    })
}

/// A message from the member with the content replaced.
fn user_message(content: Value) -> Message {
    let mut raw = message(USER, 42);
    raw.as_object_mut().unwrap().remove("text");
    for (key, value) in content.as_object().unwrap() {
        raw[key] = value.clone();
    }
    serde_json::from_value(raw).unwrap()
}

fn text(text: &str) -> Value {
    json!({ "text": text })
}

fn photo() -> Value {
    let size = json!({
        "file_id": "f", "file_unique_id": "u", "file_size": 1, "width": 1, "height": 1,
    });
    json!({ "photo": [size] })
}

fn dice() -> Value {
    json!({ "dice": { "emoji": "🎲", "value": 1 } })
}

fn from_channel(text: &str) -> Value {
    let channel = json!({ "id": CHANNEL, "type": "channel", "title": "Channel" });
    json!({ "text": text, "sender_chat": channel })
}

fn callback(clicker: i64, message_id: i64, data: &str) -> CallbackQuery {
    serde_json::from_value(json!({
        "id": "q", "from": user(clicker), "chat_instance": "c", "data": data,
        "message": message(1, message_id),
    }))
    .unwrap()
}

#[tokio::test]
async fn enforce_join_starts_a_captcha() {
    let service = Service::fake(Enforce, None);
    service.update(SUPERGROUP, USER, "left", "member").await;

    assert_eq!(service.calls(), ["mute 5", "captcha"]);
    assert_eq!(service.status(), Some(PendingCaptcha));
    assert_eq!(service.actions(), [CaptchaStarted]);
    assert_eq!(
        service.telegram.captchas.lock().unwrap()[0].buttons.len(),
        4
    );
}

#[tokio::test]
async fn shadow_join_is_only_recorded() {
    let service = Service::fake(Shadow, None);
    service.update(SUPERGROUP, USER, "left", "member").await;

    assert!(service.calls().is_empty());
    assert_eq!(service.status(), Some(Untrusted));
    assert_eq!(service.actions(), [JoinUntrusted]);
}

#[tokio::test]
async fn ignored_joins_leave_no_trace() {
    for (mode, status) in [
        (Off, None),
        (Enforce, Some(Trusted)),
        (Shadow, Some(Trusted)),
    ] {
        let service = Service::fake(mode, status);
        service.update(SUPERGROUP, ADMIN, "left", "member").await;
        assert!(service.calls().is_empty());
        assert_eq!(service.status(), status);
        assert!(service.actions().is_empty());
    }

    let service = Service::fake(Enforce, None);
    let mut bot = member("member");
    bot["user"]["is_bot"] = json!(true);
    let update = member_update(SUPERGROUP, USER, member("left"), bot);
    service.on_member_update(&update).await.unwrap();
    assert!(service.calls().is_empty());
    assert_eq!(service.status(), None);
}

#[tokio::test]
async fn member_added_by_an_admin_is_trusted() {
    let service = Service::fake(Enforce, None);
    service.update(SUPERGROUP, ADMIN, "left", "member").await;
    assert_eq!(service.calls(), ["is_admin 9"]);
    assert_eq!(service.status(), Some(Trusted));
    assert_eq!(service.actions(), [JoinTrusted]);
}

#[tokio::test]
async fn member_added_by_a_non_admin_or_unknown_actor_is_screened() {
    let service = Service::fake(Enforce, None);
    service.update(SUPERGROUP, 6, "left", "member").await;
    assert_eq!(service.status(), Some(PendingCaptcha));

    let service = Service::fake(Enforce, None).failing(&["is_admin"]);
    service.update(SUPERGROUP, ADMIN, "left", "member").await;
    assert_eq!(service.status(), Some(PendingCaptcha));
}

#[tokio::test]
async fn click_by_another_user_changes_nothing() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    let answer = service.answer_value();
    service.click(6, CAPTCHA_MESSAGE, answer).await;

    assert_eq!(service.calls(), [format!("answer {NOT_FOR_YOU}")]);
    assert!(service.has_challenge());
    assert_eq!(service.status(), Some(PendingCaptcha));
}

#[tokio::test]
async fn correct_click_lets_the_member_in() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    let answer = service.answer_value();
    service.click(USER, CAPTCHA_MESSAGE, answer).await;

    let answered = format!("answer {PASSED}");
    assert_eq!(service.calls(), [&answered, "delete 77", "lift 5"]);
    assert_eq!(service.status(), Some(Untrusted));
    assert_eq!(service.actions(), [CaptchaStarted, CaptchaPassed]);
}

#[tokio::test]
async fn wrong_click_kicks_and_a_rejoin_gets_a_new_captcha() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    service.click(USER, CAPTCHA_MESSAGE, -1).await;

    let answered = format!("answer {FAILED}");
    assert_eq!(
        service.calls(),
        [&answered, "delete 77", "ban 5", "unban 5"]
    );
    assert_eq!(service.status(), Some(Untrusted));
    assert_eq!(service.actions(), [CaptchaStarted, CaptchaFailed]);

    // Telegram reports the kick itself too.
    service.update(SUPERGROUP, 1, "member", "kicked").await;
    assert!(service.calls().is_empty());
    service.update(SUPERGROUP, USER, "left", "member").await;
    assert_eq!(service.status(), Some(PendingCaptcha));
    assert_eq!(service.actions()[2..], [CaptchaStarted]);
}

#[tokio::test]
async fn click_on_an_older_captcha_does_not_spend_the_current_one() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    service.click(USER, 1, -1).await;
    assert_eq!(service.calls(), [format!("answer {ALREADY_FINISHED}")]);
    assert!(service.has_challenge());
}

#[tokio::test]
async fn unknown_callback_is_still_answered() {
    let service = Service::fake(Enforce, None);
    let query = callback(USER, 1, "something");
    service.on_callback(&query).await.unwrap();
    assert_eq!(service.calls(), ["answer"]);
}

#[tokio::test]
async fn only_expired_challenges_are_swept() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    service.sweep_at(CAPTCHA_TTL_MINUTES - 1).await;
    assert!(service.calls().is_empty());

    service.sweep_at(CAPTCHA_TTL_MINUTES + 1).await;
    assert_eq!(service.calls(), ["delete 77", "ban 5", "unban 5"]);
    assert_eq!(service.status(), Some(Untrusted));
    assert_eq!(service.actions(), [CaptchaStarted, CaptchaTimeout]);
}

#[tokio::test]
async fn loser_of_the_race_does_nothing() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    let answer = service.answer_value();
    service.sweep_at(3).await;
    service.calls();
    service.click(USER, CAPTCHA_MESSAGE, answer).await;
    assert_eq!(service.calls(), [format!("answer {ALREADY_FINISHED}")]);
    assert_eq!(service.actions(), [CaptchaStarted, CaptchaTimeout]);

    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    let answer = service.answer_value();
    service.click(USER, CAPTCHA_MESSAGE, answer).await;
    service.calls();
    service.sweep_at(3).await;
    assert!(service.calls().is_empty());
    assert_eq!(service.actions(), [CaptchaStarted, CaptchaPassed]);
}

#[tokio::test]
async fn sweep_stops_on_shutdown() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let later = Utc::now() + Duration::minutes(3);
    service.sweep(later, &shutdown).await.unwrap();
    assert!(service.has_challenge());
}

#[tokio::test]
async fn leaving_drops_the_captcha() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    service.update(SUPERGROUP, USER, "member", "left").await;

    assert_eq!(service.calls(), ["delete 77"]);
    assert!(!service.has_challenge());
    assert_eq!(service.status(), Some(Untrusted));
    assert_eq!(service.actions(), [CaptchaStarted, LeftDuringCaptcha]);
}

#[tokio::test]
async fn promoted_member_is_no_longer_screened() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    service.update(SUPERGROUP, 1, "member", "creator").await;
    assert_eq!(service.calls(), ["delete 77"]);
    assert!(!service.has_challenge());
    assert_eq!(service.status(), Some(Trusted));
}

#[tokio::test]
async fn telegram_failures_do_not_abort_the_flow() {
    let service = Service::fake(Enforce, None).failing(&["mute", "delete", "lift", "answer"]);
    service.join(SUPERGROUP).await;
    let answer = service.answer_value();
    assert_eq!(service.actions(), [ActionFailed, CaptchaStarted]);

    service.click(USER, CAPTCHA_MESSAGE, answer).await;
    assert_eq!(service.status(), Some(Untrusted));
    // Nothing to lift: the mute has failed.
    assert_eq!(service.calls().len(), 2);
    assert_eq!(service.actions()[2..], [ActionFailed, CaptchaPassed]);
}

#[tokio::test]
async fn failed_kick_keeps_the_member_pending() {
    let service = Service::fake(Enforce, None).failing(&["ban"]);
    service.join(SUPERGROUP).await;
    service.sweep_at(3).await;
    assert_eq!(service.calls(), ["delete 77", "ban 5"]);
    assert_eq!(service.status(), Some(PendingCaptcha));
    assert_eq!(service.actions()[1..], [CaptchaTimeout, ActionFailed]);

    // Switching the mode off frees them.
    service.set_mode(SUPERGROUP, ADMIN, Off).await.unwrap();
    assert_eq!(service.status(), Some(Untrusted));
}

#[tokio::test]
async fn failed_captcha_message_still_times_out() {
    let service = Service::fake(Enforce, None).failing(&["captcha"]);
    service.join(SUPERGROUP).await;
    assert_eq!(service.status(), Some(PendingCaptcha));
    service.sweep_at(3).await;
    assert_eq!(service.calls(), ["ban 5", "unban 5"]);
}

#[tokio::test]
async fn missing_methods_of_basic_groups_are_not_recorded_as_failures() {
    let service = Service::fake(Enforce, None).failing(&["mute", "unban"]);
    service.join(BASIC_GROUP).await;
    service.sweep_at(3).await;
    assert_eq!(service.calls(), ["delete 77", "ban 5", "unban 5"]);
    assert_eq!(service.actions(), [CaptchaStarted, CaptchaTimeout]);
}

#[tokio::test]
async fn restriction_set_by_an_admin_is_kept() {
    let service = Service::fake(Enforce, None);
    let mut restricted = member("restricted");
    for (key, value) in [
        ("is_member", true),
        ("can_send_messages", false),
        ("can_send_audios", false),
        ("can_send_documents", false),
        ("can_send_photos", false),
        ("can_send_videos", false),
        ("can_send_video_notes", false),
        ("can_send_voice_notes", false),
        ("can_send_other_messages", false),
        ("can_add_web_page_previews", false),
        ("can_change_info", false),
        ("can_invite_users", false),
        ("can_pin_messages", false),
        ("can_manage_topics", false),
        ("can_send_polls", false),
    ] {
        restricted[key] = json!(value);
    }
    let update = member_update(SUPERGROUP, USER, member("left"), restricted);
    service.on_member_update(&update).await.unwrap();
    assert_eq!(service.calls(), ["captcha"]);

    let answer = service.answer_value();
    service.click(USER, CAPTCHA_MESSAGE, answer).await;
    assert_eq!(service.calls()[1..], ["delete 77"]);
}

#[tokio::test]
async fn switching_enforce_off_releases_pending_members() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    service.set_mode(SUPERGROUP, ADMIN, Shadow).await.unwrap();

    assert_eq!(service.calls(), ["delete 77", "lift 5"]);
    assert_eq!(service.status(), Some(Untrusted));
    assert_eq!(service.actions()[1..], [ModeChanged, CaptchaCancelled]);
    let log = service.storage.log.lock().unwrap();
    assert_eq!(log[1].user_id, ADMIN);
    assert_eq!(log[1].reason.as_deref(), Some("enforce -> shadow"));
}

#[tokio::test]
async fn nobody_is_kicked_from_a_disabled_chat() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    *service.storage.enabled.lock().unwrap() = false;
    service.sweep_at(3).await;
    assert_eq!(service.calls(), ["delete 77", "lift 5"]);
}

#[tokio::test]
async fn setting_the_same_mode_is_not_logged() {
    let service = Service::fake(Shadow, None);
    service.set_mode(SUPERGROUP, ADMIN, Shadow).await.unwrap();
    assert!(service.actions().is_empty());
}

#[tokio::test]
async fn pending_member_messages_are_deleted_even_if_the_request_fails() {
    let msg: Message = serde_json::from_value(message(USER, 42)).unwrap();

    let service = Service::fake(Enforce, Some(PendingCaptcha));
    assert_eq!(
        service.check_message(&msg, false).await,
        MessageVerdict::Handled
    );
    assert_eq!(service.calls(), ["delete 42"]);
    assert!(service.actions().is_empty());

    let service = Service::fake(Enforce, Some(PendingCaptcha)).failing(&["delete"]);
    assert_eq!(
        service.check_message(&msg, false).await,
        MessageVerdict::Handled
    );
    assert_eq!(service.actions(), [ActionFailed]);
}

#[tokio::test]
async fn messages_of_trusted_members_and_off_chats_pass() {
    let msg: Message = serde_json::from_value(message(USER, 42)).unwrap();
    for (mode, status) in [
        (Off, Some(PendingCaptcha)),
        (Enforce, Some(Trusted)),
        (Enforce, None),
    ] {
        let service = Service::fake(mode, status);
        assert_eq!(
            service.check_message(&msg, false).await,
            MessageVerdict::Continue
        );
        assert!(service.calls().is_empty());
        assert_eq!(service.classified(), 0);
    }
}

#[tokio::test]
async fn message_is_skipped_when_the_check_fails() {
    let msg: Message = serde_json::from_value(message(USER, 42)).unwrap();
    let mut service = Service::fake(Enforce, None);
    service.storage.broken = true;
    assert_eq!(
        service.check_message(&msg, false).await,
        MessageVerdict::Handled
    );
    assert!(service.calls().is_empty());
}

#[tokio::test]
async fn clean_first_message_makes_the_member_trusted() {
    for mode in [Enforce, Shadow] {
        let service = Service::fake(mode, Some(Untrusted)).answering(false, 0.9);
        let verdict = service.receive(text("hi")).await;
        assert_eq!(verdict, MessageVerdict::Continue);
        assert!(service.calls().is_empty());
        assert_eq!(service.status(), Some(Trusted));
        assert_eq!(service.actions(), [MarkedTrusted]);
        assert_eq!(service.last_entry().message_text, None);

        // The next one is not checked.
        service.receive(photo()).await;
        assert_eq!(service.classified(), 1);
        assert_eq!(service.actions().len(), 1);
    }
}

#[tokio::test]
async fn spam_is_banned_in_enforce() {
    for status in [Untrusted, Banned] {
        let service = Service::fake(Enforce, Some(status)).answering(true, 0.8);
        let verdict = service.receive(text("buy usdt")).await;
        assert_eq!(verdict, MessageVerdict::Handled);
        assert_eq!(service.calls(), ["delete 42", "ban_forever 5"]);
        assert_eq!(service.status(), Some(Banned));
        assert_eq!(service.actions(), [SpamBanned]);

        let entry = service.last_entry();
        assert_eq!(entry.reason.as_deref(), Some("because"));
        assert_eq!(entry.confidence, Some(0.8));
        assert_eq!(entry.message_id, Some(42));
        assert_eq!(entry.message_text.as_deref(), Some("buy usdt"));
    }
}

#[tokio::test]
async fn spam_is_only_logged_in_shadow() {
    for status in [Untrusted, PendingCaptcha, Banned] {
        let service = Service::fake(Shadow, Some(status)).answering(true, 0.9);
        let verdict = service.receive(text("buy usdt")).await;
        assert_eq!(verdict, MessageVerdict::Continue);
        assert!(service.calls().is_empty());
        assert_eq!(service.status(), Some(Trusted));
        assert_eq!(service.actions(), [SpamDetected]);
        assert_eq!(
            service.last_entry().message_text.as_deref(),
            Some("buy usdt")
        );
    }
}

#[tokio::test]
async fn bare_media_is_judged_without_the_classifier() {
    let service = Service::fake(Enforce, Some(Untrusted));
    assert_eq!(service.receive(photo()).await, MessageVerdict::Handled);
    assert_eq!(service.calls(), ["delete 42", "ban_forever 5"]);
    assert_eq!(service.status(), Some(Banned));
    assert_eq!(service.actions(), [MediaBanned]);
    assert_eq!(service.last_entry().message_text, None);
    assert_eq!(service.classified(), 0);

    let service = Service::fake(Shadow, Some(Untrusted));
    assert_eq!(service.receive(photo()).await, MessageVerdict::Continue);
    assert!(service.calls().is_empty());
    assert_eq!(service.status(), Some(Trusted));
    assert_eq!(service.actions(), [MediaDetected]);
}

#[tokio::test]
async fn failed_ban_leaves_the_member_unvetted() {
    let service = Service::fake(Enforce, Some(Untrusted))
        .answering(true, 0.9)
        .failing(&["ban_forever"]);
    let verdict = service.receive(text("buy usdt")).await;
    assert_eq!(verdict, MessageVerdict::Handled);
    assert_eq!(service.status(), Some(Untrusted));
    assert_eq!(service.actions(), [ActionFailed, SpamDetected]);
}

#[tokio::test]
async fn undecided_messages_are_held_in_enforce_and_pass_in_shadow() {
    for (mode, expected) in [
        (Enforce, MessageVerdict::Handled),
        (Shadow, MessageVerdict::Continue),
    ] {
        let unsure = Service::fake(mode, Some(Untrusted)).answering(true, 0.79);
        assert_eq!(unsure.receive(text("hm")).await, expected);
        assert_eq!(unsure.actions(), [SpamSuspected]);
        assert_eq!(unsure.last_entry().message_text.as_deref(), Some("hm"));
        assert_eq!(unsure.last_entry().confidence, Some(0.79));

        let failing = Service::fake(mode, Some(Untrusted));
        assert_eq!(failing.receive(text("hm")).await, expected);
        assert_eq!(failing.actions(), [ClassifierError]);

        let no_text = Service::fake(mode, Some(Untrusted));
        assert_eq!(no_text.receive(dice()).await, expected);
        assert!(no_text.actions().is_empty());

        for service in [unsure, failing, no_text] {
            assert!(service.calls().is_empty());
            assert_eq!(service.status(), Some(Untrusted));
        }
    }
}

#[tokio::test]
async fn hung_classifier_is_an_error() {
    let mut service = Service::fake(Enforce, Some(Untrusted)).answering(true, 1.0);
    service.classifier.hangs = true;
    service.classifier_timeout = std::time::Duration::from_millis(10);
    assert_eq!(service.receive(text("hi")).await, MessageVerdict::Handled);
    assert_eq!(service.actions(), [ClassifierError]);
    assert_eq!(service.status(), Some(Untrusted));
    assert!(service.calls().is_empty());
}

#[tokio::test]
async fn service_messages_are_not_screened() {
    let service = Service::fake(Enforce, Some(Untrusted));
    let verdict = service.receive(json!({ "new_chat_title": "t" })).await;
    assert_eq!(verdict, MessageVerdict::Continue);
    assert!(service.actions().is_empty());
}

#[tokio::test]
async fn album_is_not_banned_after_its_caption_is_held() {
    let part = |album: &str| {
        let mut part = photo();
        part["media_group_id"] = json!(album);
        part
    };
    let mut captioned = part("1");
    captioned["caption"] = json!("hi");

    let service = Service::fake(Enforce, Some(Untrusted));
    assert_eq!(service.receive(captioned).await, MessageVerdict::Handled);
    assert_eq!(service.receive(part("1")).await, MessageVerdict::Handled);
    assert!(service.calls().is_empty());
    assert_eq!(service.actions(), [ClassifierError]);

    // Another album has no caption at all.
    service.receive(part("2")).await;
    assert_eq!(service.actions(), [ClassifierError, MediaBanned]);
}

#[tokio::test]
async fn recently_trusted_member_is_banned_for_a_spam_edit() {
    let service = Service::fake(Enforce, Some(Trusted))
        .answering(true, 0.9)
        .trusted_for(23);
    assert_eq!(
        service.receive(text("spam")).await,
        MessageVerdict::Continue
    );
    assert_eq!(service.classified(), 0);

    let verdict = service.receive_edit(text("spam")).await;
    assert_eq!(verdict, MessageVerdict::Handled);
    assert_eq!(service.calls(), ["delete 42", "ban_forever 5"]);
    assert_eq!(service.status(), Some(Banned));
    assert_eq!(service.actions(), [SpamBanned]);
    assert_eq!(
        service.last_entry().reason.as_deref(),
        Some("edit: because")
    );
    assert!(service.classifier.inputs.lock().unwrap()[0].is_edit);

    let service = Service::fake(Shadow, Some(Trusted))
        .answering(true, 0.9)
        .trusted_for(23);
    let verdict = service.receive_edit(text("spam")).await;
    assert_eq!(verdict, MessageVerdict::Continue);
    assert!(service.calls().is_empty());
    assert_eq!(service.actions(), [SpamDetected]);
    assert_eq!(service.status(), Some(Trusted));
}

#[tokio::test]
async fn other_edits_of_trusted_members_change_nothing() {
    let recent = || Service::fake(Enforce, Some(Trusted)).trusted_for(1);
    for service in [
        recent().answering(false, 1.0),
        recent().answering(true, 0.5),
        recent(),
    ] {
        let verdict = service.receive_edit(text("hi")).await;
        assert_eq!(verdict, MessageVerdict::Continue);
        assert_eq!(service.classified(), 1);
        assert!(service.calls().is_empty());
        assert_eq!(service.status(), Some(Trusted));
    }

    let default_trust = Service::fake(Enforce, Some(Trusted)).answering(true, 1.0);
    let old_trust = Service::fake(Enforce, Some(Trusted))
        .answering(true, 1.0)
        .trusted_for(25);
    for service in [default_trust, old_trust] {
        let verdict = service.receive_edit(text("hi")).await;
        assert_eq!(verdict, MessageVerdict::Continue);
        assert_eq!(service.classified(), 0);
    }
}

#[tokio::test]
async fn spam_sent_as_a_channel_bans_the_channel() {
    // The placeholder sender may be stored as a trusted member.
    let service = Service::fake(Enforce, Some(Trusted)).answering(true, 0.9);
    let verdict = service.receive(from_channel("spam")).await;
    assert_eq!(verdict, MessageVerdict::Handled);
    assert_eq!(service.calls(), ["delete 42", "ban_channel -1009999999999"]);
    assert_eq!(service.status(), Some(Trusted));
    assert_eq!(service.actions(), [SpamBanned]);
    let entry = service.last_entry();
    assert_eq!(entry.user_id, CHANNEL);
    assert_eq!(entry.reason.as_deref(), Some("sent as a channel: because"));

    let service = Service::fake(Shadow, None).answering(true, 0.9);
    let verdict = service.receive(from_channel("spam")).await;
    assert_eq!(verdict, MessageVerdict::Continue);
    assert!(service.calls().is_empty());
    assert_eq!(service.actions(), [SpamDetected]);
}

#[tokio::test]
async fn harmless_channel_messages_pass_every_time() {
    let service = Service::fake(Enforce, None).answering(false, 1.0);
    for _ in 0..2 {
        let verdict = service.receive(from_channel("hi")).await;
        assert_eq!(verdict, MessageVerdict::Continue);
    }
    assert_eq!(service.classified(), 2);
    assert!(service.actions().is_empty());

    let mut bare_photo = from_channel("");
    bare_photo.as_object_mut().unwrap().remove("text");
    bare_photo["photo"] = photo()["photo"].clone();
    for service in [
        Service::fake(Enforce, None).answering(true, 0.5),
        Service::fake(Enforce, None),
    ] {
        for content in [from_channel("hi"), bare_photo.clone()] {
            assert_eq!(service.receive(content).await, MessageVerdict::Continue);
        }
        assert!(service.calls().is_empty());
    }
}

#[tokio::test]
async fn anonymous_admins_and_linked_channel_posts_are_not_screened() {
    let service = Service::fake(Enforce, None).answering(true, 1.0);
    let anonymous_admin = json!({ "text": "x", "sender_chat": chat(SUPERGROUP) });
    let mut linked_post = from_channel("x");
    linked_post["is_automatic_forward"] = json!(true);
    for content in [anonymous_admin, linked_post] {
        assert_eq!(service.receive(content).await, MessageVerdict::Continue);
    }
    assert_eq!(service.classified(), 0);
}

#[tokio::test]
async fn logged_text_and_reason_are_capped() {
    let mut service = Service::fake(Enforce, Some(Untrusted)).answering(true, 1.0);
    service.classifier.answer.as_mut().unwrap().reason = "ы".repeat(500);
    service.receive(text(&"ж".repeat(3000))).await;
    let entry = service.last_entry();
    assert_eq!(entry.message_text.unwrap().chars().count(), 1000);
    assert_eq!(entry.reason.unwrap().chars().count(), 200);
}

#[tokio::test]
async fn unban_ends_the_screening() {
    let service = Service::fake(Enforce, Some(Banned)).trusted_for(1);
    let member = MemberRef::Id(USER);
    let outcome = service.unban(SUPERGROUP, ADMIN, &member).await.unwrap();
    assert_eq!(outcome, UnbanOutcome::Done);
    assert_eq!(service.calls(), ["unban 5"]);
    assert_eq!(service.status(), Some(Trusted));
    assert_eq!(*service.storage.trust_changed_at.lock().unwrap(), None);
    assert_eq!(service.actions(), [Unbanned]);
    assert_eq!(service.last_entry().reason.as_deref(), Some("by admin 9"));

    let stranger = MemberRef::Id(6);
    let outcome = service.unban(SUPERGROUP, ADMIN, &stranger).await.unwrap();
    assert_eq!(outcome, UnbanOutcome::NotFound);
    assert_eq!(service.actions().len(), 1);
}

#[tokio::test]
async fn failed_telegram_unban_is_reported_only_where_it_should_work() {
    for (chat_id, expected) in [
        (SUPERGROUP, UnbanOutcome::TelegramFailed),
        (BASIC_GROUP, UnbanOutcome::Done),
    ] {
        let service = Service::fake(Enforce, Some(Banned)).failing(&["unban"]);
        let outcome = service.unban(chat_id, ADMIN, &MemberRef::Id(USER)).await;
        assert_eq!(outcome.unwrap(), expected);
        assert_eq!(service.status(), Some(Trusted));
    }
}

#[tokio::test]
async fn unban_cancels_an_open_captcha() {
    let service = Service::fake(Enforce, None);
    service.join(SUPERGROUP).await;
    let member = MemberRef::Id(USER);
    service.unban(SUPERGROUP, ADMIN, &member).await.unwrap();
    assert_eq!(service.calls(), ["delete 77", "lift 5", "unban 5"]);

    service.sweep_at(3).await;
    assert!(service.calls().is_empty());
    assert_eq!(service.status(), Some(Trusted));
}

#[tokio::test]
async fn trusted_member_may_remove_a_caption() {
    for mode in [Enforce, Shadow] {
        let service = Service::fake(mode, Some(Trusted)).trusted_for(1);
        let verdict = service.receive_edit(photo()).await;
        assert_eq!(verdict, MessageVerdict::Continue);
        assert!(service.calls().is_empty());
        assert!(service.actions().is_empty());
        assert_eq!(service.status(), Some(Trusted));
    }
}

#[tokio::test]
async fn only_trust_earned_by_screening_is_checked_on_edits() {
    let added = Service::fake(Enforce, None).answering(true, 1.0);
    added.update(SUPERGROUP, ADMIN, "left", "member").await;
    let promoted = Service::fake(Enforce, Some(Untrusted)).answering(true, 1.0);
    promoted.update(SUPERGROUP, 1, "member", "creator").await;
    for service in [added, promoted] {
        assert_eq!(service.status(), Some(Trusted));
        let verdict = service.receive_edit(text("spam")).await;
        assert_eq!(verdict, MessageVerdict::Continue);
        assert_eq!(service.classified(), 0);
    }

    for (mode, spam) in [(Enforce, false), (Shadow, false), (Shadow, true)] {
        let screened = Service::fake(mode, Some(Untrusted)).answering(spam, 1.0);
        screened.receive(text("hi")).await;
        assert_eq!(screened.status(), Some(Trusted));
        screened.receive_edit(text("hi")).await;
        assert_eq!(screened.classified(), 2);
    }
}
