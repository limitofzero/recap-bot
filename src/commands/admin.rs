//! Shared by the commands that only chat admins may use.

use teloxide::payloads::SendMessageSetters;
use teloxide::prelude::*;
use teloxide::types::{ReplyParameters, User};
use teloxide::RequestError;

use crate::services::chat_admin::is_chat_admin;

pub const FAILED: &str = "Не получилось выполнить команду, попробуйте позже.";
const GROUPS_ONLY: &str = "Команда работает только в группах.";
const ADMINS_ONLY: &str = "Команда доступна только администраторам чата.";

/// Returns the sender, or the refusal to reply with.
pub async fn require<'a>(bot: &Bot, msg: &'a Message) -> Result<&'a User, &'static str> {
    if !msg.chat.is_group() && !msg.chat.is_supergroup() {
        return Err(GROUPS_ONLY);
    }
    let from = msg.from.as_ref().ok_or(ADMINS_ONLY)?;
    match is_chat_admin(bot, &msg.chat, Some(from), msg.sender_chat.as_ref()).await {
        Ok(true) => Ok(from),
        Ok(false) => Err(ADMINS_ONLY),
        Err(err) => {
            log::error!("admin check failed (chat={}): {err}", msg.chat.id);
            Err(FAILED)
        }
    }
}

pub async fn reply(bot: &Bot, msg: &Message, text: String) -> Result<(), RequestError> {
    bot.send_message(msg.chat.id, text)
        .reply_parameters(ReplyParameters::new(msg.id).allow_sending_without_reply())
        .await?;
    Ok(())
}
