use std::env;

#[derive(Clone, Debug)]
pub struct BridgeConfig {
    pub name: &'static str,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub port: u16,
    pub self_url: Option<String>,
    pub agent_secret: String,
    pub mygemini: BridgeConfig,
    pub mylmarena: BridgeConfig,
    pub github_owner: String,
    pub github_token: String,
    pub control_repo: String,
    pub vercel_token: String,
    pub vercel_team_slug: String,
}

impl AppConfig {
    pub fn from_env() -> Result<Self, String> {
        let req = |key: &str| -> Result<String, String> {
            env::var(key)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("Missing required environment variable: {key}"))
        };

        Ok(Self {
            port: env::var("PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(8080),
            self_url: env::var("RENDER_EXTERNAL_URL")
                .ok()
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .filter(|u| !u.is_empty()),
            agent_secret: req("AGENT_SECRET")?,
            mygemini: BridgeConfig {
                name: "mygemini",
                base_url: env::var("MYGEMINI_URL")
                    .unwrap_or_else(|_| "https://mygemini-i7kw.onrender.com/v1".to_string())
                    .trim_end_matches('/')
                    .to_string(),
                api_key: req("MYGEMINI_KEY")?,
                model: env::var("MYGEMINI_MODEL")
                    .unwrap_or_else(|_| "gemini-3.8-flash".to_string()),
            },
            mylmarena: BridgeConfig {
                name: "mylmarena",
                base_url: env::var("MYLMARENA_URL")
                    .unwrap_or_else(|_| "https://mylmarena.onrender.com/v1".to_string())
                    .trim_end_matches('/')
                    .to_string(),
                api_key: req("MYLMARENA_KEY")?,
                model: env::var("MYLMARENA_MODEL")
                    .unwrap_or_else(|_| "claude-sonnet-5-5-high".to_string()),
            },
            github_owner: env::var("GITHUB_OWNER").unwrap_or_else(|_| "Naserkhan07".to_string()),
            github_token: req("GITHUB_TOKEN")?,
            control_repo: env::var("CONTROL_REPO")
                .unwrap_or_else(|_| "multi-agent-factory".to_string()),
            vercel_token: req("VERCEL_TOKEN")?,
            vercel_team_slug: env::var("VERCEL_TEAM_SLUG")
                .unwrap_or_else(|_| "naser-c853".to_string()),
        })
    }

    pub fn known_secrets(&self) -> Vec<&str> {
        vec![
            self.agent_secret.as_str(),
            self.mygemini.api_key.as_str(),
            self.mylmarena.api_key.as_str(),
            self.github_token.as_str(),
            self.vercel_token.as_str(),
        ]
    }
}