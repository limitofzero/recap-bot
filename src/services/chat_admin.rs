use teloxide::prelude::*;
use teloxide::types::{Chat, User};
use teloxide::RequestError;

/// Whether the sender is the owner or an administrator of the chat. Always false outside
/// of groups and supergroups.
///
/// `sender_chat` comes from the message, if there is one: an anonymous admin writes on
/// behalf of the chat itself.
pub async fn is_chat_admin(
    bot: &Bot,
    chat: &Chat,
    user: Option<&User>,
    sender_chat: Option<&Chat>,
) -> Result<bool, RequestError> {
    if let Some(known) = decide_without_request(chat, user, sender_chat) {
        return Ok(known);
    }
    let Some(user) = user else { return Ok(false) };

    let member = bot.get_chat_member(chat.id, user.id).await?;
    Ok(member.is_privileged())
}

/// `None` means Telegram has to be asked.
fn decide_without_request(
    chat: &Chat,
    user: Option<&User>,
    sender_chat: Option<&Chat>,
) -> Option<bool> {
    if !chat.is_group() && !chat.is_supergroup() {
        return Some(false);
    }
    if let Some(sender_chat) = sender_chat {
        return Some(sender_chat.id == chat.id);
    }
    // Updates without a message carry only this special user for an anonymous admin.
    match user {
        None => Some(false),
        Some(user) if user.id.is_anonymous() => Some(true),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn chat(id: i64, kind: &str) -> Chat {
        serde_json::from_value(json!({ "id": id, "type": kind, "title": "t", "first_name": "u" }))
            .unwrap()
    }

    fn user(id: u64) -> User {
        serde_json::from_value(json!({ "id": id, "is_bot": false, "first_name": "u" })).unwrap()
    }

    #[test]
    fn private_chat_has_no_admins() {
        let result = decide_without_request(&chat(5, "private"), Some(&user(5)), None);
        assert_eq!(result, Some(false));
    }

    #[test]
    fn message_on_behalf_of_the_chat_is_from_an_admin() {
        let group = chat(-1001, "supergroup");
        let channel = chat(-1002, "channel");
        let sender = user(5);
        let check = |sender_chat| decide_without_request(&group, Some(&sender), Some(sender_chat));
        assert_eq!(check(&group), Some(true));
        assert_eq!(check(&channel), Some(false));
    }

    #[test]
    fn regular_sender_is_looked_up() {
        let group = chat(-1001, "supergroup");
        assert_eq!(decide_without_request(&group, Some(&user(5)), None), None);
        assert_eq!(decide_without_request(&group, None, None), Some(false));
    }
}
