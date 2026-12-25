use chrono::{DateTime, Utc};
use teloxide::payloads::{
    AnswerCallbackQuerySetters, BanChatMemberSetters, RestrictChatMemberSetters,
    SendMessageSetters, UnbanChatMemberSetters,
};
use teloxide::prelude::*;
use teloxide::types::{
    CallbackQueryId, Chat, ChatPermissions, InlineKeyboardButton, InlineKeyboardMarkup, MessageId,
    ParseMode, User,
};

use super::captcha::CaptchaMessage;
use super::ports::{Ban, TelegramActions};
use crate::errors::AppError;
use crate::services::chat_admin;

pub struct TeloxideActions {
    bot: Bot,
}

impl TeloxideActions {
    pub fn new(bot: Bot) -> Self {
        Self { bot }
    }
}

impl TelegramActions for TeloxideActions {
    async fn is_chat_admin(&self, chat: &Chat, user: &User) -> Result<bool, AppError> {
        Ok(chat_admin::is_chat_admin(&self.bot, chat, Some(user), None).await?)
    }

    async fn mute(&self, chat_id: i64, user_id: i64, until: DateTime<Utc>) -> Result<(), AppError> {
        self.bot
            .restrict_chat_member(
                ChatId(chat_id),
                UserId(user_id as u64),
                ChatPermissions::empty(),
            )
            .until_date(until)
            .await?;
        Ok(())
    }

    async fn lift_mute(&self, chat_id: i64, user_id: i64) -> Result<(), AppError> {
        // All permissions means "no personal restrictions": the chat defaults still apply.
        self.bot
            .restrict_chat_member(
                ChatId(chat_id),
                UserId(user_id as u64),
                ChatPermissions::all(),
            )
            .await?;
        Ok(())
    }

    async fn ban(&self, chat_id: i64, user_id: i64, ban: Ban) -> Result<(), AppError> {
        let request = self
            .bot
            .ban_chat_member(ChatId(chat_id), UserId(user_id as u64));
        match ban {
            Ban::Until(until) => request.until_date(until).await?,
            Ban::Forever => request.revoke_messages(true).await?,
        };
        Ok(())
    }

    async fn ban_channel(&self, chat_id: i64, channel_id: i64) -> Result<(), AppError> {
        self.bot
            .ban_chat_sender_chat(ChatId(chat_id), ChatId(channel_id))
            .await?;
        Ok(())
    }

    async fn unban(&self, chat_id: i64, user_id: i64) -> Result<(), AppError> {
        self.bot
            .unban_chat_member(ChatId(chat_id), UserId(user_id as u64))
            .only_if_banned(true)
            .await?;
        Ok(())
    }

    async fn delete_message(&self, chat_id: i64, message_id: i64) -> Result<(), AppError> {
        self.bot
            .delete_message(ChatId(chat_id), MessageId(message_id as i32))
            .await?;
        Ok(())
    }

    async fn send_captcha(&self, chat_id: i64, captcha: &CaptchaMessage) -> Result<i64, AppError> {
        let buttons = captcha
            .buttons
            .iter()
            .map(|(label, data)| InlineKeyboardButton::callback(label, data));
        let message = self
            .bot
            .send_message(ChatId(chat_id), &captcha.text)
            .parse_mode(ParseMode::Html)
            .reply_markup(InlineKeyboardMarkup::new([buttons]))
            .await?;
        Ok(message.id.0 as i64)
    }

    async fn answer_callback(
        &self,
        id: &CallbackQueryId,
        text: Option<&str>,
    ) -> Result<(), AppError> {
        let mut request = self.bot.answer_callback_query(id.clone());
        if let Some(text) = text {
            request = request.text(text);
        }
        request.await?;
        Ok(())
    }
}
