use sqlx::PgPool;
use teloxide::types::Chat;

use crate::errors::AppError;
use crate::repositories;

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Pass,
    Drop,
    RegisterAndDrop,
}

/// Whether the bot may work in the chat. A chat seen for the first time is stored
/// as disabled, so the owner can find it and switch it on.
///
/// The flag is read on every call: a manual change in the DB applies immediately.
pub async fn is_enabled(pool: &PgPool, chat: Option<&Chat>) -> bool {
    let Some(chat) = chat else {
        log::debug!("update without a chat is dropped");
        return false;
    };
    let chat_id = chat.id.0;

    let lookup = repositories::chats::find_enabled(pool, chat_id).await;
    if let Err(err) = &lookup {
        log::error!("chat access check failed, update is dropped (chat={chat_id}): {err}");
    }

    let decision = decide(&lookup);
    if decision == Decision::RegisterAndDrop {
        let title = chat.title().unwrap_or_default();
        if let Err(err) = repositories::chats::insert_if_absent(pool, chat_id, title).await {
            log::error!("failed to register a new chat: {err}");
        }
    }
    if decision != Decision::Pass && lookup.is_ok() {
        log::debug!("update from a disabled chat is dropped (chat={chat_id})");
    }

    decision == Decision::Pass
}

/// `Ok(None)` means the chat is not stored yet. Errors fail closed.
fn decide(lookup: &Result<Option<bool>, AppError>) -> Decision {
    match lookup {
        Ok(Some(true)) => Decision::Pass,
        Ok(Some(false)) | Err(_) => Decision::Drop,
        Ok(None) => Decision::RegisterAndDrop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_chat_passes() {
        assert_eq!(decide(&Ok(Some(true))), Decision::Pass);
    }

    #[test]
    fn disabled_chat_is_dropped() {
        assert_eq!(decide(&Ok(Some(false))), Decision::Drop);
    }

    #[test]
    fn unknown_chat_is_registered_and_dropped() {
        assert_eq!(decide(&Ok(None)), Decision::RegisterAndDrop);
    }

    #[test]
    fn db_error_fails_closed() {
        let lookup = Err(AppError::DbError("connection refused".to_string()));
        assert_eq!(decide(&lookup), Decision::Drop);
    }

    #[tokio::test]
    async fn update_without_chat_is_dropped() {
        // Lazy: never connects, and the check must not need it to.
        let pool = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
        assert!(!is_enabled(&pool, None).await);
    }
}
