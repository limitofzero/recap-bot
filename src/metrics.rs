use std::time::Duration;

use crate::domain::moderation::ModerationAction;

pub fn message_received(kind: MessageKind) {
    ::metrics::counter!("bot_messages_received_total", "kind" => kind.as_str()).increment(1);
}

/// Record the duration of a database query, grouped by logical operation.
pub fn db_query(op: DbOp, elapsed: Duration) {
    ::metrics::histogram!("bot_db_query_seconds", "operation" => op.as_str())
        .record(elapsed.as_secs_f64());
}

pub fn llm_tokens(kind: TokenKind, count: u64) {
    ::metrics::counter!("bot_llm_tokens_total", "kind" => kind.as_str()).increment(count);
}

pub fn moderation_action(action: ModerationAction) {
    ::metrics::counter!("bot_moderation_actions_total", "action" => action.as_str()).increment(1);
}

#[derive(Debug, Clone, Copy)]
pub enum MessageKind {
    Text,
    Command,
    Edit,
}

impl MessageKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Command => "command",
            Self::Edit => "edit",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum DbOp {
    InsertMessage,
    SelectMessage,
    InsertChat,
    SelectChatEnabled,
    UpsertChatMember,
    UpsertUser,
    SelectTopMembers,
    SelectRecentUsersMessages,
    SelectAntispamMode,
    UpdateAntispamMode,
    SelectMemberContext,
    SelectPendingMembers,
    UpsertTrustStatus,
    UpdateTrustStatus,
    SelectMember,
    ResetTrustStatus,
    InsertChallenge,
    UpdateChallenge,
    DeleteChallenge,
    InsertModerationLog,
}

impl DbOp {
    fn as_str(self) -> &'static str {
        match self {
            Self::InsertMessage => "insert_message",
            Self::SelectMessage => "select_message",
            Self::InsertChat => "insert_chat",
            Self::SelectChatEnabled => "select_chat_enabled",
            Self::UpsertChatMember => "upsert_chat_member",
            Self::UpsertUser => "upsert_user",
            Self::SelectTopMembers => "select_top_members",
            Self::SelectRecentUsersMessages => "select_recent_user_messages",
            Self::SelectAntispamMode => "select_antispam_mode",
            Self::UpdateAntispamMode => "update_antispam_mode",
            Self::SelectMemberContext => "select_member_context",
            Self::SelectPendingMembers => "select_pending_members",
            Self::UpsertTrustStatus => "upsert_trust_status",
            Self::UpdateTrustStatus => "update_trust_status",
            Self::SelectMember => "select_member",
            Self::ResetTrustStatus => "reset_trust_status",
            Self::InsertChallenge => "insert_challenge",
            Self::UpdateChallenge => "update_challenge",
            Self::DeleteChallenge => "delete_challenge",
            Self::InsertModerationLog => "insert_moderation_log",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum TokenKind {
    Prompt,
    Completion,
}

impl TokenKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Completion => "completion",
        }
    }
}
