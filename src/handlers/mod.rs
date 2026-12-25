use teloxide::dispatching::{DpHandlerDescription, UpdateFilterExt, UpdateHandler};
use teloxide::dptree::{self, HandlerDescription};
use teloxide::types::Update;
use teloxide::RequestError;

use crate::app::AppState;
use crate::services;

pub mod commands;
pub mod message;
pub mod rate_limit;

/// The whole handler tree. The enabled-chat check sits at the root, so it applies
/// to every branch, including the ones added later.
pub fn router() -> UpdateHandler<RequestError> {
    enabled_chats_only()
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

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;
    use std::time::Duration;

    use serde_json::json;
    use sqlx::PgPool;
    use teloxide::dptree::deps;

    use super::*;
    use crate::infra::{ai_client::AiClient, rate_limiter::RateLimiter};

    const CHAT_ID: i64 = -100;

    fn update(kind: &str, text: &str) -> Update {
        let mut message = json!({
            "message_id": 1,
            "date": 0,
            "chat": { "id": CHAT_ID, "type": "group", "title": "t" },
            "from": { "id": 5, "is_bot": false, "first_name": "u" },
            "text": text,
        });
        if kind == "edited_message" {
            message["edit_date"] = json!(1);
        }
        // Not `from_value`: teloxide can read the update kind only from a borrowed key.
        let raw = json!({ "update_id": 1, kind: message }).to_string();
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
        )
    }

    #[tokio::test]
    async fn router_drops_every_kind_when_db_check_fails() {
        for (kind, text) in [
            ("message", "/recap"),
            ("message", "hi"),
            ("edited_message", "hi"),
        ] {
            // No `Bot` or `Me` is provided: reaching any branch would panic on the
            // missing dependencies.
            let result = router()
                .dispatch(deps![update(kind, text), state_with_broken_db().await])
                .await;
            assert!(matches!(result, ControlFlow::Continue(_)), "{kind} {text}");
        }
    }

    #[test]
    fn chat_filter_does_not_widen_requested_update_kinds() {
        let handler = enabled_chats_only()
            .branch(Update::filter_message().endpoint(|| async { Ok::<(), RequestError>(()) }));
        let description = format!("{:?}", handler.description());
        assert!(
            description.contains("observed: {Kind(Message)}"),
            "{description}"
        );
    }
}
