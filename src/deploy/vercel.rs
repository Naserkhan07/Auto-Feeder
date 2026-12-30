use crate::config::AppConfig;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::sleep;
use tracing::info;

pub struct VercelDeployer {
    http: Client,
    token: String,
    team_slug: String,
}

#[derive(Deserialize)]
struct DeploymentResp {
    id: String,
    url: Option<String>,
    #[serde(rename = "readyState")]
    ready_state: Option<String>,
}

impl VercelDeployer {
    pub fn new(config: &AppConfig) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(90))
            .build()
            .expect("Failed to build Vercel HTTP client");

        Self {
            http,
            token: config.vercel_token.clone(),
            team_slug: config.vercel_team_slug.clone(),
        }
    }

    pub async fn deploy_files(
        &self,
        project_name: &str,
        files: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        let vercel_files: Vec<Value> = files
            .iter()
            .filter(|(path, _)| !path.starts_with(".github/"))
            .map(|(path, data)| {
                json!({
                    "file": path,
                    "data": data
                })
            })
            .collect();

        let url = format!(
            "https://api.vercel.com/v13/deployments?slug={}&skipAutoDetectionConfirmation=1",
            self.team_slug
        );

        let payload = json!({
            "name": project_name,
            "files": vercel_files,
            "projectSettings": {
                "framework": Value::Null
            },
            "target": "production"
        });

        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.token)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Vercel deployment request failed: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            let err_txt = resp.text().await.unwrap_or_default();
            return Err(format!("Vercel API {status}: {err_txt}"));
        }

        let created: DeploymentResp = resp
            .json()
            .await
            .map_err(|e| format!("Invalid Vercel deployment response: {e}"))?;

        let dep_id = created.id;
        for _ in 0..30 {
            sleep(Duration::from_secs(5)).await;
            let poll_url = format!(
                "https://api.vercel.com/v13/deployments/{dep_id}?slug={}",
                self.team_slug
            );
            let poll_resp = self
                .http
                .get(&poll_url)
                .bearer_auth(&self.token)
                .send()
                .await
                .map_err(|e| format!("Vercel poll failed: {e}"))?;

            if let Ok(state) = poll_resp.json::<DeploymentResp>().await {
                match state.ready_state.as_deref() {
                    Some("READY") => {
                        let host = state.url.unwrap_or_else(|| format!("{project_name}.vercel.app"));
                        let live = if host.starts_with("http") {
                            host
                        } else {
                            format!("https://{host}")
                        };
                        info!(project = project_name, url = %live, "Vercel production deployment READY");
                        return Ok(live);
                    }
                    Some("ERROR") | Some("CANCELED") => {
                        return Err(format!(
                            "Vercel deployment '{dep_id}' entered state {:?}",
                            state.ready_state
                        ));
                    }
                    _ => {}
                }
            }
        }

        Err(format!("Timed out waiting for Vercel deployment '{dep_id}'"))
    }
}