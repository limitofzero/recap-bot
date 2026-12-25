use teloxide::prelude::*;
use teloxide::types::{CallbackQuery, ChatMemberUpdated, UpdateKind};
use teloxide::RequestError;

use crate::app::AppState;
use crate::services::moderation::MessageVerdict;

pub async fn on_member_update(
    update: ChatMemberUpdated,
    state: AppState,
) -> Result<(), RequestError> {
    if let Err(err) = state.moderation.on_member_update(&update).await {
        log::error!("chat member update error: {err}");
    }
    Ok(())
}

pub async fn on_callback(query: CallbackQuery, state: AppState) -> Result<(), RequestError> {
    if let Err(err) = state.moderation.on_callback(&query).await {
        log::error!("callback query error: {err}");
    }
    Ok(())
}

/// Whether the update may go further. Only messages, new and edited, are checked.
pub async fn is_allowed(update: Update, state: AppState) -> bool {
    let (msg, is_edit) = match &update.kind {
        UpdateKind::Message(msg) => (msg, false),
        UpdateKind::EditedMessage(msg) => (msg, true),
        _ => return true,
    };
    state.moderation.check_message(msg, is_edit).await == MessageVerdict::Continue
}
