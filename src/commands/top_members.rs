use std::sync::Arc;

use teloxide::{
    dispatching::dialogue::GetChatId,
    payloads::SendMessageSetters,
    requests::Requester,
    types::{Message, ParseMode},
    Bot,
};

use crate::{app::AppState, domain::promts::Prompt, handlers::rate_limit, services};

pub async fn handle(bot: Bot, msg: Message, state: AppState) -> Result<(), teloxide::RequestError> {
    if !rate_limit::allowed(&bot, &msg, &state.rate_limiter).await? {
        return Ok(());
    }

    let chat_id = msg.chat_id();
    let prompt = state
        .get_promt_or_error(Prompt::TopMembers)
        .map_err(|err| teloxide::ApiError::Unknown(err.to_string()))?;

    if let Some(chat_id) = chat_id {
        if let Ok(response) = services::statistics::top_members(
            &state.pool,
            Arc::clone(&state.ai_client),
            prompt,
            chat_id.0,
        )
        .await
        .inspect_err(|err| {
            log::error!("err when handle top_members: {}", err);
        }) {
            bot.send_message(chat_id, response)
                .parse_mode(ParseMode::Html)
                .await?;
        }
    }

    Ok(())
}
