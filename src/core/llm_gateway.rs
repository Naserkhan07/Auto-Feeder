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
    Groq,
    OpenRouter,
    OpenCode,
    KiloCode,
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
            BridgeId::Groq => &self.config.groq,
            BridgeId::OpenRouter => &self.config.openrouter,
            BridgeId::OpenCode => &self.config.opencode,
            BridgeId::KiloCode => &self.config.kilocode,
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

    fn is_flagship_model(model: &str) -> bool {
        let lower = model.to_ascii_lowercase();
        let banned = [
            "mini", "nano", "lite", "haiku", "small", "tiny", "instant", "-low",
            "8b", "7b", "3b", "9b", "14b", "20b", "24b", "27b", "32b",
            "gemma", "whisper", "tts", "image", "embed", "guard", ":batch",
        ];
        !banned.iter().any(|b| lower.contains(b))
    }

    fn flagship_models(&self, bridge_id: BridgeId, bridge: &BridgeConfig) -> Vec<String> {
        let mut list = Vec::new();
        if !bridge.model.is_empty() && Self::is_flagship_model(&bridge.model) {
            list.push(bridge.model.clone());
        }

        let defaults: &[&str] = match bridge_id {
            BridgeId::Groq => &[
                "openai/gpt-oss-120b",
            ],
            BridgeId::OpenRouter => &[
                "anthropic/claude-opus-5.6",
                "anthropic/claude-sonnet-5.6",
                "openai/gpt-5.6-terra-pro",
                "openai/gpt-5.6-luna-pro",
                "openai/gpt-5.6-sol-pro",
                "openai/gpt-5.6-cyber",
            ],
            BridgeId::OpenCode => &[
                "claude-opus-5-6",
                "gpt-6.3-astra",
                "gpt-5.3-codex",
                "kimi-k3.1-pro",
                "qwen3.8-max",
                "deepseek-v4-pro",
            ],
            BridgeId::KiloCode => &[
                "anthropic/claude-opus-5.6",
                "openai/gpt-6.3-astra",
                "anthropic/claude-sonnet-5.6",
                "prime-intellect/intellect-4:free",
                "kilo-auto/free",
            ],
            BridgeId::MyGemini => &[],
            BridgeId::MyLmArena => &[
                "deepseek-v4.1-flash-max",
                "gpt-6.2-astra-max",
                "claude-opus-5.5-high",
                "gemini-4-carbon-high",
                "kimi-k3.1-pro-max",
            ],
        };

        for m in defaults {
            if Self::is_flagship_model(m) && !list.iter().any(|x| x == m) {
                list.push((*m).to_string());
            }
        }
        list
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
        let order = if primary == fallback {
            vec![primary]
        } else {
            vec![primary, fallback]
        };
        let mut errors = Vec::new();

        for bridge_id in order {
            let bridge = self.bridge(bridge_id);
            let models = self.flagship_models(bridge_id, bridge);

            if models.is_empty() {
                errors.push(format!("{}: no flagship models configured", bridge.name));
                continue;
            }

            // Skip OpenCode immediately if no API key is configured
            if bridge_id == BridgeId::OpenCode && bridge.api_key.is_empty() {
                errors.push("opencode: OPENCODE_KEY not set, failing over".to_string());
                continue;
            }

            for (idx, model) in models.iter().enumerate() {
                let attempt = idx + 1;
                match self
                    .call_bridge(bridge, model, temperature, system_prompt, &clean_user)
                    .await
                {
                    Ok(raw) => {
                        let cleaned = self.strip_reasoning_and_fences(&raw);
                        if !cleaned.is_empty() {
                            info!(
                                role = role_name,
                                bridge = bridge.name,
                                model = %model,
                                "LLM call succeeded"
                            );
                            return Ok(cleaned);
                        }
                        errors.push(format!("{} [{}] returned empty content", bridge.name, model));
                    }
                    Err(err) => {
                        warn!(
                            role = role_name,
                            bridge = bridge.name,
                            model = %model,
                            attempt,
                            error = %err,
                            "Bridge attempt failed"
                        );
                        errors.push(format!(
                            "{} [{}] (attempt {}): {}",
                            bridge.name, model, attempt, err
                        ));

                        // Fail over immediately if OpenCode has no billing balance or CLI limit
                        if bridge_id == BridgeId::OpenCode
                            && (err.contains("billed from your") || err.contains("FreeUsageLimitError"))
                        {
                            break;
                        }

                        // Advance immediately on 401 when Kilo runs without an API key
                        if bridge_id == BridgeId::KiloCode
                            && bridge.api_key.is_empty()
                            && err.contains("401")
                        {
                            continue;
                        }

                        let delay = if err.contains("429") { 6 } else { 2 };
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

        let mut req = self.http.post(&url).json(&payload);
        if !bridge.api_key.is_empty() {
            req = req.bearer_auth(&bridge.api_key);
        }

        let resp = req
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