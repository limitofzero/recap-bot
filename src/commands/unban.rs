use teloxide::prelude::*;
use teloxide::RequestError;

use crate::app::AppState;
use crate::commands::admin;
use crate::domain::moderation::MemberRef;
use crate::services::moderation::UnbanOutcome;

const USAGE: &str = "Использование: /unban <id | @username>";
const DONE: &str = "Готово: участник разбанен и больше не проверяется.";
const NOT_FOUND: &str = "В этом чате нет такого участника.";
const TELEGRAM_FAILED: &str =
    "Участник больше не проверяется, но снять бан в Telegram не удалось. Проверьте права бота.";

pub async fn handle(
    bot: Bot,
    msg: Message,
    args: String,
    state: AppState,
) -> Result<(), RequestError> {
    let text = match admin::require(&bot, &msg).await {
        Err(refusal) => refusal,
        Ok(from) => match parse_member(&args) {
            None => USAGE,
            Some(member) => {
                let (chat_id, actor_id) = (msg.chat.id.0, from.id.0 as i64);
                match state.moderation.unban(chat_id, actor_id, &member).await {
                    Ok(UnbanOutcome::Done) => DONE,
                    Ok(UnbanOutcome::NotFound) => NOT_FOUND,
                    Ok(UnbanOutcome::TelegramFailed) => TELEGRAM_FAILED,
                    Err(err) => {
                        log::error!("unban command error (chat={chat_id}): {err}");
                        admin::FAILED
                    }
                }
            }
        },
    };
    admin::reply(&bot, &msg, text.to_string()).await
}

fn parse_member(args: &str) -> Option<MemberRef> {
    let args = args.trim();
    if let Some(username) = args.strip_prefix('@') {
        let valid = !username.is_empty()
            && username
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        return valid.then(|| MemberRef::Username(username.to_string()));
    }
    let id = args.parse().ok().filter(|&id: &i64| id > 0)?;
    Some(MemberRef::Id(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_and_username_are_accepted() {
        assert_eq!(parse_member(" 42 "), Some(MemberRef::Id(42)));
        assert_eq!(
            parse_member("@Some_Nick1"),
            Some(MemberRef::Username("Some_Nick1".to_string()))
        );
    }

    #[test]
    fn anything_else_is_rejected() {
        for args in [
            "", " ", "@", "nick", "@a b", "@ник", "42 43", "-42", "0", "4.2",
        ] {
            assert_eq!(parse_member(args), None, "{args:?}");
        }
        assert_eq!(parse_member("99999999999999999999"), None);
    }
}
