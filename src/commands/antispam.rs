use teloxide::prelude::*;
use teloxide::types::ChatMemberKind;
use teloxide::RequestError;

use crate::app::AppState;
use crate::commands::admin::{self, FAILED};
use crate::domain::moderation::AntispamMode;

const USAGE: &str = "Использование: /antispam off|shadow|enforce";
const SUPERGROUPS_ONLY: &str =
    "Режим enforce работает только в супергруппах. В обычной группе доступен shadow.";

pub async fn handle(
    bot: Bot,
    msg: Message,
    args: String,
    state: AppState,
) -> Result<(), RequestError> {
    let text = respond(&bot, &msg, &args, &state).await;
    admin::reply(&bot, &msg, text).await
}

async fn respond(bot: &Bot, msg: &Message, args: &str, state: &AppState) -> String {
    let from = match admin::require(bot, msg).await {
        Ok(from) => from,
        Err(refusal) => return refusal.to_string(),
    };

    let chat_id = msg.chat.id;
    let args = args.trim().to_lowercase();
    if args.is_empty() {
        return match state.moderation.mode(chat_id.0).await {
            Ok(mode) => format!("Режим антиспама: {mode}."),
            Err(err) => {
                log::error!("antispam command: failed to read the mode: {err}");
                FAILED.to_string()
            }
        };
    }
    let Ok(mode) = args.parse::<AntispamMode>() else {
        return USAGE.to_string();
    };

    if !is_available(mode, msg.chat.is_group()) {
        return SUPERGROUPS_ONLY.to_string();
    }
    if mode != AntispamMode::Off {
        match bot.get_chat_member(chat_id, UserId(state.bot.id)).await {
            Ok(me) => {
                let missing = missing_rights(&me.kind, mode);
                if !missing.is_empty() {
                    return format!(
                        "Режим {mode} не включён. Боту не хватает: {}.",
                        missing.join(", ")
                    );
                }
            }
            Err(err) => {
                log::error!("antispam command: failed to check the bot rights: {err}");
                return FAILED.to_string();
            }
        }
    }

    match state
        .moderation
        .set_mode(chat_id.0, from.id.0 as i64, mode)
        .await
    {
        Ok(()) => format!("Режим антиспама: {mode}."),
        Err(err) => {
            log::error!("antispam command: failed to change the mode: {err}");
            FAILED.to_string()
        }
    }
}

/// A basic group has no mute, and a person kicked from it cannot come back by a link, so a
/// failed captcha would remove them for good.
fn is_available(mode: AntispamMode, is_basic_group: bool) -> bool {
    mode != AntispamMode::Enforce || !is_basic_group
}

/// Telegram sends join updates only to admin bots, so even `shadow` needs that.
fn missing_rights(bot: &ChatMemberKind, mode: AntispamMode) -> Vec<&'static str> {
    if mode == AntispamMode::Off {
        return vec![];
    }
    if !bot.is_privileged() {
        return match mode {
            AntispamMode::Enforce => {
                vec!["прав администратора с блокировкой участников и удалением сообщений"]
            }
            _ => vec!["прав администратора"],
        };
    }

    let mut missing = vec![];
    if mode == AntispamMode::Enforce {
        if !bot.can_restrict_members() {
            missing.push("права блокировать участников");
        }
        if !bot.can_delete_messages() {
            missing.push("права удалять сообщения");
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn admin(can_restrict: bool, can_delete: bool) -> ChatMemberKind {
        serde_json::from_value(json!({
            "status": "administrator", "is_anonymous": false, "can_be_edited": false,
            "can_manage_chat": true, "can_change_info": false, "can_manage_video_chats": false,
            "can_invite_users": false, "can_promote_members": false,
            "can_restrict_members": can_restrict, "can_delete_messages": can_delete,
        }))
        .unwrap()
    }

    #[test]
    fn enforce_needs_a_supergroup() {
        assert!(!is_available(AntispamMode::Enforce, true));
        assert!(is_available(AntispamMode::Enforce, false));
        assert!(is_available(AntispamMode::Shadow, true));
        assert!(is_available(AntispamMode::Off, true));
    }

    #[test]
    fn regular_member_cannot_run_the_antispam() {
        let member: ChatMemberKind = serde_json::from_value(json!({ "status": "member" })).unwrap();
        assert_eq!(
            missing_rights(&member, AntispamMode::Shadow),
            ["прав администратора"]
        );
        assert_eq!(missing_rights(&member, AntispamMode::Enforce).len(), 1);
        assert!(missing_rights(&member, AntispamMode::Off).is_empty());
    }

    #[test]
    fn enforce_names_each_missing_right() {
        let missing = |restrict, delete, mode| missing_rights(&admin(restrict, delete), mode);
        let (ban, delete) = ("права блокировать участников", "права удалять сообщения");
        assert!(missing(false, false, AntispamMode::Shadow).is_empty());
        assert!(missing(true, true, AntispamMode::Enforce).is_empty());
        assert_eq!(missing(false, true, AntispamMode::Enforce), [ban]);
        assert_eq!(missing(true, false, AntispamMode::Enforce), [delete]);
        assert_eq!(missing(false, false, AntispamMode::Enforce), [ban, delete]);
    }
}
