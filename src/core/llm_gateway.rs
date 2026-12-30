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

#[derive(Deserialize)]
struct ModelsListResp {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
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

    /// Walks all Arena text/coding models in priority order using explicit else-if fallbacks,
    /// then queries /v1/models for any remaining live catalog entries if needed.
    async fn next_lmarena_model(&self, bridge: &BridgeConfig, tried: &[String]) -> Option<String> {
        let has_tried = |m: &str| tried.iter().any(|t| t == m);

        if !has_tried("deepseek-v4.1-flash-max") {
            return Some("deepseek-v4.1-flash-max".to_string());
        } else if !has_tried("gpt-6.2-astra-max") {
            return Some("gpt-6.2-astra-max".to_string());
        } else if !has_tried("claude-opus-5.5-high") {
            return Some("claude-opus-5.5-high".to_string());
        } else if !has_tried("gemini-4-carbon-high") {
            return Some("gemini-4-carbon-high".to_string());
        } else if !has_tried("kimi-k3.1-pro-max") {
            return Some("kimi-k3.1-pro-max".to_string());
        } else if !has_tried("gpt-6.2-sol-max") {
            return Some("gpt-6.2-sol-max".to_string());
        } else if !has_tried("gpt-6.1-terra-max") {
            return Some("gpt-6.1-terra-max".to_string());
        } else if !has_tried("gpt-6-luna-max") {
            return Some("gpt-6-luna-max".to_string());
        } else if !has_tried("deepseek-v4.1-flash-high") {
            return Some("deepseek-v4.1-flash-high".to_string());
        } else if !has_tried("gpt-6.3-astra-medium") {
            return Some("gpt-6.3-astra-medium".to_string());
        } else if !has_tried("claude-fable-5.2-high") {
            return Some("claude-fable-5.2-high".to_string());
        } else if !has_tried("claude-haiku-5.5-high") {
            return Some("claude-haiku-5.5-high".to_string());
        } else if !has_tried("gemini-4-hydrogen-high") {
            return Some("gemini-4-hydrogen-high".to_string());
        } else if !has_tried("gemini-4-neon-high") {
            return Some("gemini-4-neon-high".to_string());
        } else if !has_tried("gemini-3.8-flash-high") {
            return Some("gemini-3.8-flash-high".to_string());
        } else if !has_tried("kimi-k3") {
            return Some("kimi-k3".to_string());
        } else if !has_tried("gpt-6.1-terra-low") {
            return Some("gpt-6.1-terra-low".to_string());
        } else if !has_tried("gemini-omni-1.2-flash") {
            return Some("gemini-omni-1.2-flash".to_string());
        } else if !has_tried("gemini-omni-1.1-flash") {
            return Some("gemini-omni-1.1-flash".to_string());
        } else if !has_tried("gemini-omni-flash") {
            return Some("gemini-omni-flash".to_string());
        } else if !has_tried("doodlesock-v4.1-flash-high") {
            return Some("doodlesock-v4.1-flash-high".to_string());
        } else if !has_tried("claude-opus-5.6") {
            return Some("claude-opus-5.6".to_string());
        }

        // Fallback to any remaining non-image/non-audio model in the live /v1/models catalog
        let url = format!("{}/models", bridge.base_url);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&bridge.api_key)
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let parsed: ModelsListResp = resp.json().await.ok()?;
        parsed
            .data
            .into_iter()
            .map(|m| m.id)
            .find(|id| {
                !has_tried(id)
                    && !id.contains("image")
                    && !id.contains("tts")
                    && !id.contains("whisper")
            })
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
            let mut active_model = bridge.model.clone();
            let mut tried_models = vec![active_model.clone()];
            let max_attempts = if bridge_id == BridgeId::MyLmArena { 12 } else { 2 };

            for attempt in 1..=max_attempts {
                match self
                    .call_bridge(bridge, &active_model, temperature, system_prompt, &clean_user)
                    .await
                {
                    Ok(raw) => {
                        let cleaned = self.strip_reasoning_and_fences(&raw);
                        if !cleaned.is_empty() {
                            info!(
                                role = role_name,
                                bridge = bridge.name,
                                model = %active_model,
                                "LLM call succeeded"
                            );
                            return Ok(cleaned);
                        }
                        errors.push(format!("{} [{}] returned empty content", bridge.name, active_model));
                    }
                    Err(err) => {
                        warn!(
                            role = role_name,
                            bridge = bridge.name,
                            model = %active_model,
                            attempt,
                            error = %err,
                            "Bridge attempt failed"
                        );
                        errors.push(format!(
                            "{} [{}] (attempt {}): {}",
                            bridge.name, active_model, attempt, err
                        ));

                        if bridge_id == BridgeId::MyLmArena {
                            if err.contains("Timed out waiting for Chrome Arena worker") {
                                sleep(Duration::from_secs(3)).await;
                            }
                            if let Some(next_model) = self.next_lmarena_model(bridge, &tried_models).await {
                                warn!(
                                    bridge = bridge.name,
                                    failed_model = %active_model,
                                    next_model = %next_model,
                                    "Falling back to next Arena model"
                                );
                                tried_models.push(next_model.clone());
                                active_model = next_model;
                                continue;
                            }
                            break;
                        }

                        let delay = if err.contains("429") {
                            8 * attempt as u64
                        } else {
                            3 * attempt as u64
                        };
                        sleep(Duration::from_secs(delay)).await;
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
        model: &str,
        temperature: f32,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<String, String> {
        let url = format!("{}/chat/completions", bridge.base_url);
        let payload = ChatCompletionReq {
            model,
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