use rand::seq::SliceRandom;
use rand::{Rng, RngExt};
use teloxide::types::User;
use teloxide::utils::html;

pub const CAPTCHA_TTL_MINUTES: i64 = 2;

const OPTIONS_COUNT: usize = 4;
const CALLBACK_PREFIX: &str = "captcha";

/// A sum of two small numbers with shuffled answer options.
#[derive(Debug, Clone)]
pub struct Captcha {
    left: i32,
    right: i32,
    options: Vec<i32>,
}

/// A captcha ready to be sent: HTML text and (label, callback data) buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptchaMessage {
    pub text: String,
    pub buttons: Vec<(String, String)>,
}

impl Captcha {
    pub fn generate(rng: &mut impl Rng) -> Self {
        let left = rng.random_range(1..=9);
        let right = rng.random_range(1..=9);
        let answer = left + right;

        let mut options: Vec<i32> = (answer - 5..=answer + 5)
            .filter(|&value| value > 0 && value != answer)
            .collect();
        options.shuffle(rng);
        options.truncate(OPTIONS_COUNT - 1);
        options.push(answer);
        options.shuffle(rng);

        Self {
            left,
            right,
            options,
        }
    }

    pub fn answer(&self) -> i32 {
        self.left + self.right
    }

    pub fn message_for(&self, user: &User) -> CaptchaMessage {
        // The name is chosen by the joiner; `user_mention` escapes it.
        let mention = html::user_mention(user.id, &user.full_name());
        CaptchaMessage {
            text: format!(
                "{mention}, чтобы писать в чат, решите пример: {} + {} = ?\n\
                 Время: {CAPTCHA_TTL_MINUTES} мин., попытка одна.",
                self.left, self.right
            ),
            buttons: self
                .options
                .iter()
                .map(|&value| (value.to_string(), callback_data(user.id.0, value)))
                .collect(),
        }
    }
}

fn callback_data(user_id: u64, value: i32) -> String {
    format!("{CALLBACK_PREFIX}:{user_id}:{value}")
}

/// Returns the challenged user and the chosen value.
pub fn parse_callback_data(data: &str) -> Option<(u64, i32)> {
    let (user_id, value) = data
        .strip_prefix(CALLBACK_PREFIX)?
        .strip_prefix(':')?
        .split_once(':')?;
    Some((user_id.parse().ok()?, value.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use super::*;

    fn user(name: &str) -> User {
        serde_json::from_value(json!({ "id": 5, "is_bot": false, "first_name": name })).unwrap()
    }

    #[test]
    fn options_are_distinct_with_one_correct() {
        for _ in 0..1000 {
            let captcha = Captcha::generate(&mut rand::rng());
            let distinct: HashSet<_> = captcha.options.iter().collect();
            assert_eq!(captcha.options.len(), 4, "{captcha:?}");
            assert_eq!(distinct.len(), 4, "{captcha:?}");
            assert!(captcha.options.iter().all(|&value| value > 0));
            assert!(captcha.options.contains(&captcha.answer()));
        }
    }

    #[test]
    fn position_of_the_correct_option_varies() {
        let positions: HashSet<_> = (0..1000)
            .map(|_| {
                let captcha = Captcha::generate(&mut rand::rng());
                let answer = captcha.answer();
                captcha.options.iter().position(|&value| value == answer)
            })
            .collect();
        assert_eq!(positions.len(), 4);
    }

    #[test]
    fn callback_data_holds_only_user_and_shown_value() {
        let message = Captcha::generate(&mut rand::rng()).message_for(&user("u"));
        for (label, data) in &message.buttons {
            assert_eq!(data, &format!("captcha:5:{label}"));
            assert_eq!(parse_callback_data(data), Some((5, label.parse().unwrap())));
        }
        // Telegram limit.
        assert!(callback_data(u64::MAX, i32::MIN).len() <= 64);
    }

    #[test]
    fn foreign_callback_data_is_rejected() {
        for data in [
            "",
            "captcha",
            "captcha:5",
            "captcha:x:1",
            "captcha5:1",
            "other:5:1",
        ] {
            assert_eq!(parse_callback_data(data), None, "{data}");
        }
    }

    #[test]
    fn display_name_is_escaped() {
        let message =
            Captcha::generate(&mut rand::rng()).message_for(&user("</a><b>x</b> & \"y\""));
        assert!(
            message.text.starts_with(
                "<a href=\"tg://user?id=5\">&lt;/a&gt;&lt;b&gt;x&lt;/b&gt; &amp; \"y\"</a>,"
            ),
            "{}",
            message.text
        );
    }
}
