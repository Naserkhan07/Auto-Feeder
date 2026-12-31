use crate::config::AppConfig;
use crate::state::{BuildState, LessonEntry};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{
    header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT},
    Client, StatusCode,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;
use tracing::{info, warn};

pub struct GitHubClient {
    http: Client,
    owner: String,
    control_repo: String,
}

#[derive(Deserialize)]
struct GitRefResp {
    object: GitRefObj,
}

#[derive(Deserialize)]
struct GitRefObj {
    sha: String,
}

#[derive(Deserialize)]
struct GitCommitResp {
    tree: GitTreeRef,
}

#[derive(Deserialize)]
struct GitTreeRef {
    sha: String,
}

#[derive(Deserialize)]
struct CreatedShaResp {
    sha: String,
}

#[derive(Deserialize)]
struct ContentFileResp {
    content: String,
    sha: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkflowRunInfo {
    pub id: u64,
    pub status: String,
    pub conclusion: Option<String>,
    pub html_url: String,
}

#[derive(Deserialize)]
struct WorkflowRunsResp {
    workflow_runs: Vec<WorkflowRunInfo>,
}

#[derive(Deserialize)]
struct JobsResp {
    jobs: Vec<JobInfo>,
}

#[derive(Deserialize)]
struct JobInfo {
    id: u64,
    name: String,
    conclusion: Option<String>,
}

impl GitHubClient {
    pub fn new(config: &AppConfig) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", config.github_token))
                .expect("Invalid GITHUB_TOKEN header"),
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static("multi-agent-factory-rust"),
        );
        headers.insert(
            "X-GitHub-Api-Version",
            HeaderValue::from_static("2022-11-28"),
        );

        let http = Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(60))
            .build()
            .expect("Failed to build GitHub HTTP client");

        Self {
            http,
            owner: config.github_owner.clone(),
            control_repo: config.control_repo.clone(),
        }
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub async fn ensure_repo(&self, repo: &str, description: &str) -> Result<(), String> {
        let check_url = format!("https://api.github.com/repos/{}/{repo}", self.owner);
        let resp = self
            .http
            .get(&check_url)
            .send()
            .await
            .map_err(|e| format!("GitHub repo check failed: {e}"))?;

        if resp.status() == StatusCode::OK {
            return Ok(());
        }

        let create_url = "https://api.github.com/user/repos";
        let payload = json!({
            "name": repo,
            "description": description,
            "private": false,
            "auto_init": true
        });

        let created = self
            .http
            .post(create_url)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("GitHub repo creation failed: {e}"))?;

        if !created.status().is_success() && created.status() != StatusCode::UNPROCESSABLE_ENTITY {
            let body = created.text().await.unwrap_or_default();
            return Err(format!("Failed creating repo '{repo}': {body}"));
        }

        info!(repo, "Created GitHub repository");
        Ok(())
    }

    pub async fn list_owned_repos(&self) -> Vec<String> {
        let url = format!(
            "https://api.github.com/users/{}/repos?per_page=100&sort=created",
            self.owner
        );
        let Ok(resp) = self.http.get(&url).send().await else {
            return Vec::new();
        };
        let Ok(items) = resp.json::<Vec<Value>>().await else {
            return Vec::new();
        };
        items
            .into_iter()
            .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
            .collect()
    }

    /// Atomically commits a full BTreeMap of files to `main` via the Git Data API.
    pub async fn push_files_tree(
        &self,
        repo: &str,
        files: &BTreeMap<String, String>,
        commit_message: &str,
    ) -> Result<String, String> {
        if files.is_empty() {
            return Err("Refusing to push empty file tree".to_string());
        }

        let base = format!("https://api.github.com/repos/{}/{repo}", self.owner);

        // Ensure `main` branch exists
        let ref_url = format!("{base}/git/ref/heads/main");
        let ref_resp = self
            .http
            .get(&ref_url)
            .send()
            .await
            .map_err(|e| format!("Failed reading main ref: {e}"))?;

        if ref_resp.status() == StatusCode::NOT_FOUND {
            let init_url = format!("{base}/contents/README.md");
            let init_body = json!({
                "message": "chore: initialize repository",
                "content": STANDARD.encode(format!("# {repo}\n"))
            });
            self.http
                .put(&init_url)
                .json(&init_body)
                .send()
                .await
                .map_err(|e| format!("Failed initializing empty repo: {e}"))?;
        }

        let parent_sha = self
            .get_json::<GitRefResp>(&ref_url)
            .await?
            .object
            .sha;

        let base_tree_sha = self
            .get_json::<GitCommitResp>(&format!("{base}/git/commits/{parent_sha}"))
            .await?
            .tree
            .sha;

        let mut tree_entries = Vec::with_capacity(files.len());
        for (path, content) in files {
            let blob_resp: CreatedShaResp = self
                .post_json(
                    &format!("{base}/git/blobs"),
                    &json!({
                        "content": STANDARD.encode(content.as_bytes()),
                        "encoding": "base64"
                    }),
                )
                .await?;

            tree_entries.push(json!({
                "path": path,
                "mode": "100644",
                "type": "blob",
                "sha": blob_resp.sha
            }));
        }

        let tree_resp: CreatedShaResp = self
            .post_json(
                &format!("{base}/git/trees"),
                &json!({
                    "base_tree": base_tree_sha,
                    "tree": tree_entries
                }),
            )
            .await?;

        let commit_resp: CreatedShaResp = self
            .post_json(
                &format!("{base}/git/commits"),
                &json!({
                    "message": commit_message,
                    "tree": tree_resp.sha,
                    "parents": [parent_sha]
                }),
            )
            .await?;

        let patch_url = ref_url.replace("/git/ref/", "/git/refs/");
        let patch_resp = self
            .http
            .patch(&patch_url)
            .json(&json!({
                "sha": commit_resp.sha,
                "force": true
            }))
            .send()
            .await
            .map_err(|e| format!("Failed updating main ref: {e}"))?;

        if !patch_resp.status().is_success() {
            let txt = patch_resp.text().await.unwrap_or_default();
            return Err(format!("Git ref update failed: {txt}"));
        }

        info!(repo, sha = %commit_resp.sha, count = files.len(), "Committed file tree");
        Ok(commit_resp.sha)
    }

    pub async fn dispatch_workflow(
        &self,
        repo: &str,
        workflow_file: &str,
        inputs: Value,
    ) -> Result<(), String> {
        let url = format!(
            "https://api.github.com/repos/{}/{repo}/actions/workflows/{workflow_file}/dispatches",
            self.owner
        );
        let resp = self
            .http
            .post(&url)
            .json(&json!({
                "ref": "main",
                "inputs": inputs
            }))
            .send()
            .await
            .map_err(|e| format!("Failed dispatching workflow: {e}"))?;

        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("Workflow dispatch rejected: {body}"));
        }
        Ok(())
    }

    pub async fn latest_workflow_run(&self, repo: &str) -> Result<Option<WorkflowRunInfo>, String> {
        let url = format!(
            "https://api.github.com/repos/{}/{repo}/actions/runs?per_page=1",
            self.owner
        );
        let parsed: WorkflowRunsResp = self.get_json(&url).await?;
        Ok(parsed.workflow_runs.into_iter().next())
    }

    pub async fn fetch_failed_job_logs(&self, repo: &str, run_id: u64) -> Result<String, String> {
        let url = format!(
            "https://api.github.com/repos/{}/{repo}/actions/runs/{run_id}/jobs",
            self.owner
        );
        let jobs_resp: JobsResp = self.get_json(&url).await?;
        let mut combined = String::new();

        for job in jobs_resp.jobs {
            if job.conclusion.as_deref() == Some("failure") {
                let log_url = format!(
                    "https://api.github.com/repos/{}/{repo}/actions/jobs/{}/logs",
                    self.owner, job.id
                );
                if let Ok(resp) = self.http.get(&log_url).send().await {
                    if let Ok(txt) = resp.text().await {
                        let tail: String = txt
                            .lines()
                            .rev()
                            .take(120)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<Vec<_>>()
                            .join("\n");
                        combined.push_str(&format!("=== JOB: {} ===\n{}\n", job.name, tail));
                    }
                }
            }
        }
        Ok(combined)
    }

    pub async fn latest_release_video_url(&self, repo: &str) -> Option<String> {
        let url = format!(
            "https://api.github.com/repos/{}/{repo}/releases/latest",
            self.owner
        );
        let val: Value = self.get_json(&url).await.ok()?;
        let assets = val.get("assets")?.as_array()?;
        for asset in assets {
            let name = asset.get("name")?.as_str()?;
            if name.ends_with(".mp4") || name.ends_with(".webm") || name.ends_with(".gif") {
                return asset
                    .get("browser_download_url")
                    .and_then(|u| u.as_str())
                    .map(String::from);
            }
        }
        None
    }

    pub async fn save_checkpoint(&self, state: &BuildState) -> Result<(), String> {
        let serialized = serde_json::to_string_pretty(state)
            .map_err(|e| format!("Failed serializing BuildState: {e}"))?;

        let run_path = format!("state/runs/{}.json", state.run_id);
        self.upsert_control_file(
            &run_path,
            &serialized,
            &format!("checkpoint({}): {:?}", state.run_id, state.stage),
        )
        .await?;

        self.upsert_control_file(
            "state/latest.json",
            &serialized,
            &format!("checkpoint(latest): {} -> {:?}", state.run_id, state.stage),
        )
        .await
    }

    pub async fn load_checkpoint(&self, run_id: Option<&str>) -> Option<BuildState> {
        let path = match run_id {
            Some(id) => format!("state/runs/{id}.json"),
            None => "state/latest.json".to_string(),
        };
        let (raw, _) = self.read_control_file(&path).await?;
        serde_json::from_str::<BuildState>(&raw).ok()
    }

    pub async fn load_lessons(&self) -> Vec<LessonEntry> {
        let Some((raw, _)) = self.read_control_file("state/lessons.json").await else {
            return Vec::new();
        };
        serde_json::from_str::<Vec<LessonEntry>>(&raw).unwrap_or_default()
    }

    pub async fn append_lessons(&self, new_entries: Vec<LessonEntry>) -> Result<(), String> {
        if new_entries.is_empty() {
            return Ok(());
        }
        let mut all = self.load_lessons().await;
        all.extend(new_entries);
        if all.len() > 50 {
            all = all.split_off(all.len() - 50);
        }
        let json_str = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
        self.upsert_control_file(
            "state/lessons.json",
            &json_str,
            "chore(memory): append build lessons",
        )
        .await
    }

    async fn read_control_file(&self, path: &str) -> Option<(String, String)> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/contents/{path}",
            self.owner, self.control_repo
        );
        let parsed: ContentFileResp = self.get_json(&url).await.ok()?;
        let cleaned = parsed.content.replace('\n', "");
        let bytes = STANDARD.decode(cleaned).ok()?;
        let text = String::from_utf8(bytes).ok()?;
        Some((text, parsed.sha))
    }

    async fn upsert_control_file(
        &self,
        path: &str,
        content: &str,
        message: &str,
    ) -> Result<(), String> {
        if let Err(e) = self
            .ensure_repo(
                &self.control_repo,
                "Autonomous Multi-Agent Software Factory Control Plane",
            )
            .await
        {
            warn!("Could not verify control repo: {e}");
        }

        let existing_sha = self.read_control_file(path).await.map(|(_, sha)| sha);
        let url = format!(
            "https://api.github.com/repos/{}/{}/contents/{path}",
            self.owner, self.control_repo
        );

        let mut payload = json!({
            "message": message,
            "content": STANDARD.encode(content.as_bytes())
        });
        if let Some(sha) = existing_sha {
            payload["sha"] = json!(sha);
        }

        let resp = self
            .http
            .put(&url)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Failed writing control file '{path}': {e}"))?;

        if !resp.status().is_success() {
            let txt = resp.text().await.unwrap_or_default();
            return Err(format!("Control file upsert failed for '{path}': {txt}"));
        }
        Ok(())
    }

    async fn get_json<T: DeserializeOwned>(&self, url: &str) -> Result<T, String> {
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| format!("GitHub GET '{url}' failed: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("GitHub GET {status}: {body}"));
        }
        resp.json::<T>()
            .await
            .map_err(|e| format!("GitHub JSON parse error: {e}"))
    }

    async fn post_json<T: DeserializeOwned>(&self, url: &str, body: &Value) -> Result<T, String> {
        let resp = self
            .http
            .post(url)
            .json(body)
            .send()
            .await
            .map_err(|e| format!("GitHub POST '{url}' failed: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            let txt = resp.text().await.unwrap_or_default();
            return Err(format!("GitHub POST {status}: {txt}"));
        }
        resp.json::<T>()
            .await
            .map_err(|e| format!("GitHub POST JSON parse error: {e}"))
    }
}