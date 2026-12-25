use teloxide::dispatching::{DpHandlerDescription, UpdateFilterExt, UpdateHandler};
use teloxide::dptree::{self, HandlerDescription};
use teloxide::types::Update;
use teloxide::RequestError;

use crate::app::AppState;
use crate::services;

pub mod commands;
pub mod message;
pub mod moderation;
pub mod rate_limit;

/// The whole handler tree. The enabled-chat check and the antispam gate sit at the root,
/// so they apply to every branch, including the ones added later.
pub fn router() -> UpdateHandler<RequestError> {
    enabled_chats_only()
        .chain(allowed_messages_only())
        .branch(Update::filter_chat_member().endpoint(moderation::on_member_update))
        .branch(Update::filter_callback_query().endpoint(moderation::on_callback))
        .branch(commands::router())
        .branch(Update::filter_message().endpoint(message::handle))
        .branch(Update::filter_edited_message().endpoint(message::handle))
}

/// Replaces the teloxide default, which logs the whole update, message text included.
pub fn log_unhandled(update: &Update) {
    log::debug!(
        "unhandled update {} (chat={:?})",
        update.id.0,
        update.chat().map(|chat| chat.id.0)
    );
}

fn enabled_chats_only() -> UpdateHandler<RequestError> {
    // With the default description of a filter, teloxide would subscribe the bot to
    // all update kinds; `entry` leaves that decision to the branches.
    dptree::filter_async_with_description(
        DpHandlerDescription::entry(),
        |update: Update, state: AppState| async move {
            services::chat_access::is_enabled(&state.pool, update.chat()).await
        },
    )
}

/// Stops messages the antispam has already dealt with; other updates pass through.
fn allowed_messages_only() -> UpdateHandler<RequestError> {
    // `entry` for the same reason as above.
    dptree::filter_async_with_description(DpHandlerDescription::entry(), moderation::is_allowed)
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;
    use std::time::Duration;

    use serde_json::json;
    use sqlx::PgPool;
    use teloxide::dptree::deps;
    use teloxide::types::Me;
    use teloxide::Bot;

    use super::*;
    use crate::infra::{ai_client::AiClient, rate_limiter::RateLimiter};

    const CHAT_ID: i64 = -100;

    fn update(kind: &str, text: &str) -> Update {
        let chat = json!({ "id": CHAT_ID, "type": "group", "title": "t" });
        let user = json!({ "id": 5, "is_bot": false, "first_name": "u" });
        let mut message = json!({
            "message_id": 1, "date": 1, "chat": chat, "from": user, "text": text,
        });
        if kind == "edited_message" {
            message["edit_date"] = json!(1);
        }
        let payload = match kind {
            "callback_query" => json!({
                "id": "q", "from": user, "chat_instance": "c", "data": text, "message": message,
            }),
            "chat_member" => json!({
                "chat": chat, "from": user, "date": 1,
                "old_chat_member": { "user": user, "status": "left" },
                "new_chat_member": { "user": user, "status": "member" },
            }),
            _ => message,
        };
        // Not `from_value`: teloxide can read the update kind only from a borrowed key.
        let raw = json!({ "update_id": 1, kind: payload }).to_string();
        let update: Update = serde_json::from_str(&raw).unwrap();
        assert!(update.chat().is_some(), "bad fixture: {update:?}");
        update
    }

    /// The pool is closed, so every query fails without a database.
    async fn state_with_broken_db() -> AppState {
        let pool = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
        pool.close().await;
        AppState::new(
            pool,
            AiClient::new(String::new(), String::new(), String::new()),
            RateLimiter::new(None, 1, Duration::from_secs(1)),
            "bot".to_string(),
            1,
            Bot::new("unused"),
        )
    }

    #[tokio::test]
    async fn router_drops_every_kind_when_db_check_fails() {
        for (kind, text) in [
            ("message", "/recap"),
            ("message", "hi"),
            ("edited_message", "hi"),
            ("chat_member", ""),
            ("callback_query", "captcha:5:7"),
        ] {
            // No `Bot` or `Me` is provided: reaching any branch would panic on the
            // missing dependencies.
            let result = router()
                .dispatch(deps![update(kind, text), state_with_broken_db().await])
                .await;
            assert!(matches!(result, ControlFlow::Continue(_)), "{kind} {text}");
        }
    }

    #[tokio::test]
    async fn state_is_enough_for_every_handler() {
        // The dispatcher runs the same check on start and panics if something is missing.
        dptree::type_check(
            router().sig(),
            &deps![state_with_broken_db().await],
            &[
                dptree::Type::of::<Bot>(),
                dptree::Type::of::<Update>(),
                dptree::Type::of::<Me>(),
            ],
        );
    }

    /// Telegram does not send `chat_member` unless asked, and everything else the bot
    /// does not handle must not be requested either.
    #[test]
    fn router_requests_exactly_the_handled_update_kinds() {
        let description = format!("{:?}", router().description());
        let (_, observed) = description.split_once("observed: {").unwrap();
        let (observed, _) = observed.split_once('}').unwrap();
        let mut kinds: Vec<_> = observed.split(", ").collect();
        kinds.sort_unstable();
        assert_eq!(
            kinds,
            [
                "Kind(CallbackQuery)",
                "Kind(ChatMember)",
                "Kind(EditedMessage)",
                "Kind(Message)",
            ]
        );
    }
}
