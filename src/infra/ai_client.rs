use std::time::Duration;

use reqwest::Client;

use crate::errors::AppError;

/// Providers may echo parts of the request (chat messages) in error bodies, and
/// `AppError` ends up in the logs, so only a short prefix of the body is kept.
const MAX_ERROR_BODY_CHARS: usize = 300;

#[derive(Debug, serde::Serialize)]
struct Message<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, serde::Serialize)]
struct RequestBody<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat>,
}

#[derive(Debug, serde::Serialize)]
struct ResponseFormat {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Debug, serde::Deserialize)]
pub struct ChatResponse {
    pub choices: Vec<Choice>,
    pub usage: Option<Usage>,
}

#[derive(Debug, serde::Deserialize)]
pub struct Choice {
    pub message: ResponseMessage,
    pub finish_reason: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
pub struct ResponseMessage {
    pub content: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
}

pub struct AiClient {
    client: Client,
    api_key: String,
    uri: String,
    model: String,
}

impl AiClient {
    pub fn new(api_key: String, uri: String, model: String) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .expect("failed to build reqwest client");
        Self {
            client,
            api_key,
            uri,
            model,
        }
    }

    pub async fn make_request(
        &self,
        system_prompt: &str,
        user_prompt: &str,
        as_json: bool,
    ) -> Result<String, AppError> {
        let response_format = if as_json {
            Some(ResponseFormat {
                kind: "json_object",
            })
        } else {
            None
        };

        let body = RequestBody {
            model: &self.model,
            messages: vec![
                Message {
                    role: "system",
                    content: system_prompt,
                },
                Message {
                    role: "user",
                    content: user_prompt,
                },
            ],
            response_format,
        };

        let response = self
            .client
            .post(&self.uri)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|err| AppError::AiResponse(format!("send: {}", err)))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(AppError::AiResponse(format!(
                "status: {}, body: {}",
                status,
                truncate_error_body(&body)
            )));
        }

        let parsed: ChatResponse = response
            .json()
            .await
            .map_err(|e| AppError::AiResponse(format!("parse: {}", e)))?;

        if let Some(usage) = &parsed.usage {
            log::debug!(
                "LLM usage: prompt={} completion={} total={}",
                usage.prompt_tokens,
                usage.completion_tokens,
                usage.total_tokens
            );
            crate::metrics::llm_tokens(
                crate::metrics::TokenKind::Prompt,
                usage.prompt_tokens as u64,
            );
            crate::metrics::llm_tokens(
                crate::metrics::TokenKind::Completion,
                usage.completion_tokens as u64,
            );
        }

        let choice = parsed
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| AppError::AiResponse("no choices in response".to_string()))?;

        if choice.finish_reason.as_deref() == Some("length") {
            log::warn!("LLM response was truncated due to length limit");
        }

        Ok(choice.message.content)
    }
}

fn truncate_error_body(body: &str) -> String {
    match body.char_indices().nth(MAX_ERROR_BODY_CHARS) {
        Some((end, _)) => format!("{}... (truncated)", &body[..end]),
        None => body.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_error_body_is_unchanged() {
        assert_eq!(truncate_error_body("bad request"), "bad request");

        let at_limit = "a".repeat(MAX_ERROR_BODY_CHARS);
        assert_eq!(truncate_error_body(&at_limit), at_limit);
    }

    #[test]
    fn long_ascii_error_body_is_cut_and_marked() {
        let body = "a".repeat(MAX_ERROR_BODY_CHARS + 1);
        let expected = format!("{}... (truncated)", "a".repeat(MAX_ERROR_BODY_CHARS));
        assert_eq!(truncate_error_body(&body), expected);
    }

    #[test]
    fn multi_byte_error_body_is_cut_on_char_boundary() {
        // The leading one-byte char puts every Cyrillic char at an odd byte offset.
        let body = format!("a{}", "ж".repeat(MAX_ERROR_BODY_CHARS));
        let expected = format!("a{}... (truncated)", "ж".repeat(MAX_ERROR_BODY_CHARS - 1));
        assert_eq!(truncate_error_body(&body), expected);
    }

    #[test]
    fn empty_error_body_stays_empty() {
        assert_eq!(truncate_error_body(""), "");
    }
}
