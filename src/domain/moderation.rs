use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};

use crate::errors::AppError;

/// Per chat antispam switch, `chats.antispam_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntispamMode {
    Off,
    /// Observe only: nothing visible happens in the chat.
    Shadow,
    Enforce,
}

impl AntispamMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Shadow => "shadow",
            Self::Enforce => "enforce",
        }
    }
}

impl fmt::Display for AntispamMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AntispamMode {
    type Err = AppError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "off" => Ok(Self::Off),
            "shadow" => Ok(Self::Shadow),
            "enforce" => Ok(Self::Enforce),
            _ => Err(AppError::UnknownValue("antispam mode", value.to_string())),
        }
    }
}

/// Per chat member trust, `chat_members.trust_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustStatus {
    PendingCaptcha,
    Untrusted,
    Trusted,
    Banned,
}

impl TrustStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PendingCaptcha => "pending_captcha",
            Self::Untrusted => "untrusted",
            Self::Trusted => "trusted",
            Self::Banned => "banned",
        }
    }
}

impl FromStr for TrustStatus {
    type Err = AppError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pending_captcha" => Ok(Self::PendingCaptcha),
            "untrusted" => Ok(Self::Untrusted),
            "trusted" => Ok(Self::Trusted),
            "banned" => Ok(Self::Banned),
            _ => Err(AppError::UnknownValue("trust status", value.to_string())),
        }
    }
}

/// What is written to `moderation_log.action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModerationAction {
    JoinTrusted,
    JoinUntrusted,
    CaptchaStarted,
    CaptchaPassed,
    CaptchaFailed,
    CaptchaTimeout,
    /// The captcha was dropped because `enforce` is no longer active in the chat.
    CaptchaCancelled,
    LeftDuringCaptcha,
    MarkedTrusted,
    SpamBanned,
    MediaBanned,
    /// Spam that did not lead to a ban: `shadow`, or the ban has failed.
    SpamDetected,
    MediaDetected,
    /// The classifier says spam but is not sure.
    SpamSuspected,
    ClassifierError,
    Unbanned,
    ModeChanged,
    ActionFailed,
}

impl ModerationAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::JoinTrusted => "join_trusted",
            Self::JoinUntrusted => "join_untrusted",
            Self::CaptchaStarted => "captcha_started",
            Self::CaptchaPassed => "captcha_passed",
            Self::CaptchaFailed => "captcha_failed",
            Self::CaptchaTimeout => "captcha_timeout",
            Self::CaptchaCancelled => "captcha_cancelled",
            Self::LeftDuringCaptcha => "left_during_captcha",
            Self::MarkedTrusted => "marked_trusted",
            Self::SpamBanned => "spam_banned",
            Self::MediaBanned => "media_banned",
            Self::SpamDetected => "spam_detected",
            Self::MediaDetected => "media_detected",
            Self::SpamSuspected => "spam_suspected",
            Self::ClassifierError => "classifier_error",
            Self::Unbanned => "unbanned",
            Self::ModeChanged => "mode_changed",
            Self::ActionFailed => "action_failed",
        }
    }
}

/// One row of `moderation_log`.
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub chat_id: i64,
    pub user_id: i64,
    pub action: ModerationAction,
    pub mode: AntispamMode,
    pub reason: Option<String>,
    pub confidence: Option<f32>,
    pub message_id: Option<i64>,
    pub message_text: Option<String>,
}

impl LogEntry {
    pub fn new(chat_id: i64, user_id: i64, action: ModerationAction, mode: AntispamMode) -> Self {
        Self {
            chat_id,
            user_id,
            action,
            mode,
            reason: None,
            confidence: None,
            message_id: None,
            message_text: None,
        }
    }

    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// Mode of a chat together with the status of one member; `status` is `None` when the
/// member is not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberContext {
    pub mode: AntispamMode,
    pub status: Option<TrustStatus>,
    /// `None` for a member trusted without a check.
    pub trust_changed_at: Option<DateTime<Utc>>,
}

/// How an admin names a member in a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberRef {
    Id(i64),
    /// Without `@`, in any case.
    Username(String),
}

/// A captcha removed from `join_challenges`; the holder decides its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub chat_id: i64,
    pub user_id: i64,
    pub answer: i32,
    pub message_id: Option<i64>,
    pub muted: bool,
    pub mode: AntispamMode,
    /// False when the owner switched the whole bot off in this chat.
    pub chat_enabled: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct NewChallenge {
    pub answer: i32,
    pub expires_at: DateTime<Utc>,
}
