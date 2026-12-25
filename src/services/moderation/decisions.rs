//! What to do in each situation, without any IO.

use chrono::{DateTime, Duration, Utc};
use teloxide::types::{ChatMemberKind, UntilDate};

use super::screening::Subject;
use crate::domain::moderation::{
    AntispamMode, Challenge, MemberContext, ModerationAction, TrustStatus,
};

/// How long after a member becomes trusted their edits are still checked: a harmless first
/// message may be turned into an advert later.
const EDIT_CHECK_HOURS: i64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberChange {
    Joined,
    Left,
    Promoted,
    Other,
}

pub fn classify_change(old: &ChatMemberKind, new: &ChatMemberKind) -> MemberChange {
    if new.is_privileged() {
        return if old.is_privileged() {
            MemberChange::Other
        } else {
            MemberChange::Promoted
        };
    }
    match (old.is_present(), new.is_present()) {
        (false, true) => MemberChange::Joined,
        (true, false) => MemberChange::Left,
        _ => MemberChange::Other,
    }
}

/// Whether the member came with a restriction that lasts longer than the captcha mute
/// would. It was set by an admin, so the bot must neither replace nor lift it.
pub fn has_own_restriction(kind: &ChatMemberKind, mute_until: DateTime<Utc>) -> bool {
    match kind {
        ChatMemberKind::Restricted(restricted) => match restricted.until_date {
            UntilDate::Forever => true,
            UntilDate::Date(date) => date > mute_until,
        },
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinDecision {
    Ignore,
    Trust,
    MarkUntrusted,
    StartCaptcha,
}

pub fn decide_join(is_bot: bool, context: MemberContext, added_by_admin: bool) -> JoinDecision {
    if is_bot || context.status == Some(TrustStatus::Trusted) {
        return JoinDecision::Ignore;
    }
    match context.mode {
        AntispamMode::Off => JoinDecision::Ignore,
        _ if added_by_admin => JoinDecision::Trust,
        AntispamMode::Shadow => JoinDecision::MarkUntrusted,
        AntispamMode::Enforce => JoinDecision::StartCaptcha,
    }
}

/// How a claimed challenge ends. Both variants carry the action to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Let the member in as `untrusted`.
    Admit(ModerationAction),
    Kick(ModerationAction),
}

pub fn decide_click(challenge: &Challenge, value: i32) -> Resolution {
    if value == challenge.answer {
        Resolution::Admit(ModerationAction::CaptchaPassed)
    } else {
        kick_if_enforced(challenge, ModerationAction::CaptchaFailed)
    }
}

pub fn decide_expiry(challenge: &Challenge) -> Resolution {
    kick_if_enforced(challenge, ModerationAction::CaptchaTimeout)
}

/// Nobody is kicked from a chat where the bot or `enforce` has been switched off.
fn kick_if_enforced(challenge: &Challenge, action: ModerationAction) -> Resolution {
    if challenge.chat_enabled && challenge.mode == AntispamMode::Enforce {
        Resolution::Kick(action)
    } else {
        Resolution::Admit(ModerationAction::CaptchaCancelled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageDecision {
    Pass,
    Delete,
    Screen(Subject),
}

pub fn decide_message(
    context: MemberContext,
    from_channel: bool,
    is_edit: bool,
    now: DateTime<Utc>,
) -> MessageDecision {
    if context.mode == AntispamMode::Off {
        return MessageDecision::Pass;
    }
    if from_channel {
        return MessageDecision::Screen(Subject::Channel);
    }
    // A member who is not stored joined before the antispam was switched on.
    match context.status.unwrap_or(TrustStatus::Trusted) {
        TrustStatus::PendingCaptcha if context.mode == AntispamMode::Enforce => {
            MessageDecision::Delete
        }
        TrustStatus::PendingCaptcha | TrustStatus::Untrusted | TrustStatus::Banned => {
            MessageDecision::Screen(Subject::Unvetted)
        }
        TrustStatus::Trusted => {
            let recently = context
                .trust_changed_at
                .is_some_and(|at| now - at < Duration::hours(EDIT_CHECK_HOURS));
            if is_edit && recently {
                MessageDecision::Screen(Subject::RecentlyTrusted)
            } else {
                MessageDecision::Pass
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use AntispamMode::*;
    use TrustStatus::*;

    fn kind(value: Value) -> ChatMemberKind {
        serde_json::from_value(value).unwrap()
    }

    fn restricted(is_member: bool, until_date: i64) -> ChatMemberKind {
        kind(json!({
            "status": "restricted", "is_member": is_member, "until_date": until_date,
            "can_send_messages": false, "can_send_audios": false, "can_send_documents": false,
            "can_send_photos": false, "can_send_videos": false, "can_send_video_notes": false,
            "can_send_voice_notes": false, "can_send_other_messages": false,
            "can_add_web_page_previews": false, "can_change_info": false,
            "can_invite_users": false, "can_pin_messages": false, "can_manage_topics": false,
            "can_send_polls": false,
        }))
    }

    fn context(mode: AntispamMode, status: Option<TrustStatus>) -> MemberContext {
        MemberContext {
            mode,
            status,
            trust_changed_at: None,
        }
    }

    fn challenge(mode: AntispamMode, chat_enabled: bool) -> Challenge {
        Challenge {
            chat_id: -1,
            user_id: 5,
            answer: 7,
            message_id: None,
            muted: true,
            mode,
            chat_enabled,
        }
    }

    #[test]
    fn membership_changes_are_classified() {
        let member = || kind(json!({ "status": "member" }));
        let left = || kind(json!({ "status": "left" }));
        let kicked = || kind(json!({ "status": "kicked", "until_date": 0 }));
        let owner = || kind(json!({ "status": "creator", "is_anonymous": false }));

        for (old, new, expected) in [
            (left(), member(), MemberChange::Joined),
            (kicked(), member(), MemberChange::Joined),
            (left(), restricted(true, 0), MemberChange::Joined),
            (restricted(false, 0), member(), MemberChange::Joined),
            (
                restricted(false, 0),
                restricted(true, 0),
                MemberChange::Joined,
            ),
            (member(), left(), MemberChange::Left),
            (member(), kicked(), MemberChange::Left),
            (
                restricted(true, 0),
                restricted(false, 0),
                MemberChange::Left,
            ),
            (member(), restricted(true, 0), MemberChange::Other),
            (restricted(true, 0), member(), MemberChange::Other),
            (kicked(), left(), MemberChange::Other),
            (left(), restricted(false, 0), MemberChange::Other),
            (member(), owner(), MemberChange::Promoted),
            (left(), owner(), MemberChange::Promoted),
            (owner(), member(), MemberChange::Other),
        ] {
            assert_eq!(classify_change(&old, &new), expected, "{old:?} -> {new:?}");
        }
    }

    #[test]
    fn only_a_longer_restriction_belongs_to_an_admin() {
        let until = DateTime::from_timestamp(1000, 0).unwrap();
        assert!(has_own_restriction(&restricted(true, 0), until));
        assert!(has_own_restriction(&restricted(true, 1001), until));
        assert!(!has_own_restriction(&restricted(true, 1000), until));
        assert!(!has_own_restriction(
            &kind(json!({ "status": "member" })),
            until
        ));
    }

    #[test]
    fn join_is_ignored_for_bots_off_mode_and_trusted_members() {
        assert_eq!(
            decide_join(true, context(Enforce, None), false),
            JoinDecision::Ignore
        );
        assert_eq!(
            decide_join(false, context(Off, None), false),
            JoinDecision::Ignore
        );
        assert_eq!(
            decide_join(false, context(Off, None), true),
            JoinDecision::Ignore
        );
        for mode in [Shadow, Enforce] {
            let returning = context(mode, Some(Trusted));
            assert_eq!(decide_join(false, returning, false), JoinDecision::Ignore);
        }
    }

    #[test]
    fn join_decision_depends_on_mode_and_actor() {
        for status in [None, Some(Untrusted), Some(PendingCaptcha), Some(Banned)] {
            let shadow = context(Shadow, status);
            let enforce = context(Enforce, status);
            assert_eq!(
                decide_join(false, shadow, false),
                JoinDecision::MarkUntrusted
            );
            assert_eq!(
                decide_join(false, enforce, false),
                JoinDecision::StartCaptcha
            );
            assert_eq!(decide_join(false, shadow, true), JoinDecision::Trust);
            assert_eq!(decide_join(false, enforce, true), JoinDecision::Trust);
        }
    }

    #[test]
    fn click_and_expiry_outcomes() {
        use ModerationAction::*;

        let active = challenge(Enforce, true);
        assert_eq!(decide_click(&active, 7), Resolution::Admit(CaptchaPassed));
        assert_eq!(decide_click(&active, 8), Resolution::Kick(CaptchaFailed));
        assert_eq!(decide_expiry(&active), Resolution::Kick(CaptchaTimeout));

        for inactive in [
            challenge(Off, true),
            challenge(Shadow, true),
            challenge(Enforce, false),
        ] {
            assert_eq!(
                decide_click(&inactive, 8),
                Resolution::Admit(CaptchaCancelled)
            );
            assert_eq!(
                decide_expiry(&inactive),
                Resolution::Admit(CaptchaCancelled)
            );
        }
    }

    #[test]
    fn message_decision_depends_on_status() {
        const UNVETTED: MessageDecision = MessageDecision::Screen(Subject::Unvetted);
        const PASS: MessageDecision = MessageDecision::Pass;

        for (mode, status, expected) in [
            (Enforce, Some(PendingCaptcha), MessageDecision::Delete),
            (Shadow, Some(PendingCaptcha), UNVETTED),
            (Enforce, Some(Untrusted), UNVETTED),
            (Shadow, Some(Untrusted), UNVETTED),
            (Enforce, Some(Banned), UNVETTED),
            (Shadow, Some(Banned), UNVETTED),
            (Enforce, Some(Trusted), PASS),
            (Enforce, None, PASS),
            (Shadow, None, PASS),
            (Off, Some(PendingCaptcha), PASS),
            (Off, Some(Untrusted), PASS),
        ] {
            for is_edit in [false, true] {
                let decision = decide_message(context(mode, status), false, is_edit, Utc::now());
                assert_eq!(decision, expected, "{mode} {status:?} edit={is_edit}");
            }
        }
    }

    #[test]
    fn edits_are_checked_only_soon_after_the_trust_was_given() {
        let now = Utc::now();
        let decide = |mode, age: Option<Duration>, is_edit| {
            let context = MemberContext {
                mode,
                status: Some(Trusted),
                trust_changed_at: age.map(|age| now - age),
            };
            decide_message(context, false, is_edit, now)
        };
        let recheck = MessageDecision::Screen(Subject::RecentlyTrusted);
        let inside = Some(Duration::hours(24) - Duration::seconds(1));
        for mode in [Shadow, Enforce] {
            assert_eq!(decide(mode, inside, true), recheck);
            assert_eq!(decide(mode, inside, false), MessageDecision::Pass);
            assert_eq!(
                decide(mode, Some(Duration::hours(24)), true),
                MessageDecision::Pass
            );
            assert_eq!(decide(mode, None, true), MessageDecision::Pass);
        }
        assert_eq!(decide(Off, inside, true), MessageDecision::Pass);
    }

    #[test]
    fn channel_senders_are_always_screened() {
        let decide = |mode| {
            let placeholder = context(mode, Some(Trusted));
            decide_message(placeholder, true, false, Utc::now())
        };
        let screen = MessageDecision::Screen(Subject::Channel);
        assert_eq!(decide(Shadow), screen);
        assert_eq!(decide(Enforce), screen);
        assert_eq!(decide(Off), MessageDecision::Pass);
    }
}
