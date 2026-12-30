use crate::config::{AppConfig, BridgeConfig};
use regex::Regex;
use reqwest::Client;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::time::Duration;
use tokio::time::sleep;
use tracing::{info, warn};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BridgeId {
    MyGemini,
    MyLmArena,
}

#[derive(Serialize)]
struct ChatCompletionReq<'a> {
    model: &'a str,
    temperature: f32,
    messages: Vec<ChatMsg<'a>>,
}

#[derive(Serialize)]
struct ChatMsg<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Deserialize)]
struct ChatCompletionResp {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: MessageContent,
}

#[derive(Deserialize)]
struct MessageContent {
    content: Option<String>,
}

pub struct LlmGateway {
    http: Client,
    config: AppConfig,
    think_re: Regex,
}

impl LlmGateway {
    pub fn new(config: AppConfig) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(180))
            .build()
            .expect("Failed to initialize LLM gateway HTTP client");

        Self {
            http,
            config,
            think_re: Regex::new(r"(?is)<think>.*?</think>").unwrap(),
        }
    }

    fn bridge(&self, id: BridgeId) -> &BridgeConfig {
        match id {
            BridgeId::MyGemini => &self.config.mygemini,
            BridgeId::MyLmArena => &self.config.mylmarena,
        }
    }

    pub fn scrub_secrets(&self, input: &str) -> String {
        let mut out = input.to_string();
        for secret in self.config.known_secrets() {
            if !secret.is_empty() {
                out = out.replace(secret, "[REDACTED]");
            }
        }
        out
    }

    pub async fn complete_text(
        &self,
        role_name: &str,
        primary: BridgeId,
        fallback: BridgeId,
        temperature: f32,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<String, String> {
        let clean_user = self.scrub_secrets(user_prompt);
        let order = [primary, fallback];
        let mut errors = Vec::new();

        for bridge_id in order {
            let bridge = self.bridge(bridge_id);
            for attempt in 1..=2 {
                match self
                    .call_bridge(bridge, temperature, system_prompt, &clean_user)
                    .await
                {
                    Ok(raw) => {
                        let cleaned = self.strip_reasoning_and_fences(&raw);
                        if !cleaned.is_empty() {
                            info!(
                                role = role_name,
                                bridge = bridge.name,
                                model = %bridge.model,
                                "LLM call succeeded"
                            );
                            return Ok(cleaned);
                        }
                        errors.push(format!("{} returned empty content", bridge.name));
                    }
                    Err(err) => {
                        warn!(
                            role = role_name,
                            bridge = bridge.name,
                            attempt,
                            error = %err,
                            "Bridge attempt failed"
                        );
                        errors.push(format!("{} (attempt {}): {}", bridge.name, attempt, err));
                        sleep(Duration::from_secs(3 * attempt)).await;
                    }
                }
            }
        }

        Err(format!(
            "All bridges exhausted for role '{role_name}': {}",
            errors.join(" | ")
        ))
    }

    pub async fn complete_json<T: DeserializeOwned>(
        &self,
        role_name: &str,
        primary: BridgeId,
        fallback: BridgeId,
        temperature: f32,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<T, String> {
        let raw = self
            .complete_text(
                role_name,
                primary,
                fallback,
                temperature,
                system_prompt,
                user_prompt,
            )
            .await?;

        let json_slice = extract_json_block(&raw).unwrap_or(raw.as_str());
        serde_json::from_str::<T>(json_slice).map_err(|e| {
            format!(
                "JSON parse error in role '{role_name}': {e}. Preview: {}",
                json_slice.chars().take(300).collect::<String>()
            )
        })
    }

    async fn call_bridge(
        &self,
        bridge: &BridgeConfig,
        temperature: f32,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<String, String> {
        let url = format!("{}/chat/completions", bridge.base_url);
        let payload = ChatCompletionReq {
            model: &bridge.model,
            temperature,
            messages: vec![
                ChatMsg {
                    role: "system",
                    content: system_prompt,
                },
                ChatMsg {
                    role: "user",
                    content: user_prompt,
                },
            ],
        };

        let resp = self
            .http
            .post(&url)
            .bearer_auth(&bridge.api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("HTTP transport error: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(format!(
                "HTTP {status}: {}",
                body.chars().take(240).collect::<String>()
            ));
        }

        let parsed: ChatCompletionResp = resp
            .json()
            .await
            .map_err(|e| format!("Invalid OpenAI response envelope: {e}"))?;

        parsed
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .ok_or_else(|| "Missing choices[0].message.content".to_string())
    }

    fn strip_reasoning_and_fences(&self, raw: &str) -> String {
        let without_think = self.think_re.replace_all(raw, "");
        let trimmed = without_think.trim();

        if let Some(rest) = trimmed.strip_prefix("```") {
            let body = match rest.find('\n') {
                Some(idx) => &rest[idx + 1..],
                None => rest,
            };
            if let Some(stripped) = body.strip_suffix("```") {
                return stripped.trim().to_string();
            }
        }
        trimmed.to_string()
    }
}

fn extract_json_block(text: &str) -> Option<&str> {
    let obj_start = text.find('{');
    let arr_start = text.find('[');
    let (start, open, close) = match (obj_start, arr_start) {
        (Some(o), Some(a)) if o < a => (o, '{', '}'),
        (Some(_), Some(a)) => (a, '[', ']'),
        (Some(o), None) => (o, '{', '}'),
        (None, Some(a)) => (a, '[', ']'),
        (None, None) => return None,
    };

    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;

    for (offset, ch) in text[start..].char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            c if c == open => depth += 1,
            c if c == close => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&text[start..=start + offset]);
                }
            }
            _ => {}
        }
    }
    None
}