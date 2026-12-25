use std::sync::Arc;

use serde::Deserialize;

use super::ports::SpamClassifier;
use super::screening::SpamCheckInput;
use crate::errors::AppError;
use crate::infra::ai_client::AiClient;

/// The answer of the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Classification {
    pub spam: bool,
    /// How sure the model is, 0..=1.
    pub confidence: f64,
    pub reason: String,
}

pub struct AiClassifier {
    client: Arc<AiClient>,
    prompt: &'static str,
}

impl AiClassifier {
    pub fn new(client: Arc<AiClient>, prompt: &'static str) -> Self {
        Self { client, prompt }
    }
}

impl SpamClassifier for AiClassifier {
    async fn classify(&self, input: &SpamCheckInput) -> Result<Classification, AppError> {
        // As JSON the message stays one string value and cannot break out of its place.
        let input =
            serde_json::to_string(input).map_err(|err| AppError::AiResponse(err.to_string()))?;
        let answer = self.client.make_request(self.prompt, &input, true).await?;
        parse_answer(&answer)
    }
}

/// Some providers ignore the requested format and wrap the object in a markdown code fence.
fn strip_code_fence(answer: &str) -> &str {
    let answer = answer.trim();
    let Some(inner) = answer
        .strip_prefix("```")
        .and_then(|rest| rest.strip_suffix("```"))
    else {
        return answer;
    };
    inner.strip_prefix("json").unwrap_or(inner)
}

/// The error never quotes the answer: it may repeat the message text.
fn parse_answer(answer: &str) -> Result<Classification, AppError> {
    let invalid = |what: &str| AppError::AiResponse(format!("invalid spam check answer: {what}"));

    let parsed: Classification = serde_json::from_str(strip_code_fence(answer))
        .map_err(|_| invalid("does not match the schema"))?;
    if !(0.0..=1.0).contains(&parsed.confidence) {
        return Err(invalid("confidence is out of range"));
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_answers_are_parsed() {
        let expected = Classification {
            spam: true,
            confidence: 0.9,
            reason: "job offer".to_string(),
        };
        for answer in [
            r#"{"spam": true, "confidence": 0.9, "reason": "job offer"}"#,
            r#" {"reason": "job offer", "extra": [1], "confidence": 0.9, "spam": true} "#,
        ] {
            assert_eq!(parse_answer(answer).unwrap(), expected);
        }
        for edge in ["0", "1", "1.0"] {
            let answer = format!(r#"{{"spam": false, "confidence": {edge}, "reason": ""}}"#);
            assert!(parse_answer(&answer).is_ok(), "{edge}");
        }
    }

    #[test]
    fn invalid_answers_are_errors() {
        for answer in [
            "",
            "spam",
            "[]",
            r#"{"confidence": 0.9, "reason": "x"}"#,
            r#"{"spam": true, "reason": "x"}"#,
            r#"{"spam": true, "confidence": 0.9}"#,
            r#"{"spam": "true", "confidence": 0.9, "reason": "x"}"#,
            r#"{"spam": true, "confidence": "0.9", "reason": "x"}"#,
            r#"{"spam": true, "confidence": null, "reason": "x"}"#,
            r#"{"spam": true, "confidence": 0.9, "reason": 1}"#,
            r#"{"spam": true, "confidence": 1.01, "reason": "x"}"#,
            r#"{"spam": true, "confidence": -0.1, "reason": "x"}"#,
            r#"{"spam": true, "confidence": 95, "reason": "x"}"#,
            r#"{"spam": true, "confidence": 0.9, "reason": "x"} {}"#,
        ] {
            assert!(parse_answer(answer).is_err(), "{answer}");
        }
    }

    #[test]
    fn one_code_fence_is_tolerated() {
        let object = r#"{"spam": true, "confidence": 0.9, "reason": "x"}"#;
        for answer in [
            format!("```json\n{object}\n```"),
            format!("```\n{object}\n```"),
            format!("```json{object}```"),
            format!(" \n\n```json\n\n  {object}  \n```\n "),
            format!("\n {object} \n"),
        ] {
            assert!(parse_answer(&answer).is_ok(), "{answer}");
        }
        for answer in [
            format!("```json\n{object}\n```\nThis is spam."),
            format!("Here is the verdict: {object}"),
            format!("Here is the verdict:\n```json\n{object}\n```"),
            format!("```json\n{object}"),
            format!("```json\n{object}\n{object}\n```"),
            format!("```\n```json\n{object}\n```\n```"),
            "```json\n```".to_string(),
            "```".to_string(),
        ] {
            assert!(parse_answer(&answer).is_err(), "{answer}");
        }
    }

    #[test]
    fn error_does_not_quote_the_answer() {
        let err = parse_answer(r#"{"spam": "secret text"}"#).unwrap_err();
        assert!(!err.to_string().contains("secret"), "{err}");
        let err = parse_answer("```json\nsecret text\n```").unwrap_err();
        assert!(!err.to_string().contains("secret"), "{err}");
    }
}
