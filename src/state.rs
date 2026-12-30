use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    HiringInfra,
    MicroSaas,
    NextgenConsumer,
}

impl Track {
    pub fn next(self) -> Self {
        match self {
            Track::HiringInfra => Track::MicroSaas,
            Track::MicroSaas => Track::NextgenConsumer,
            Track::NextgenConsumer => Track::HiringInfra,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Track::HiringInfra => "hiring_infra",
            Track::MicroSaas => "micro_saas",
            Track::NextgenConsumer => "nextgen_consumer",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeployTarget {
    Vercel,
    DockerOnly,
    None,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResearchBrief {
    pub track: Track,
    pub repo_name: String,
    pub title: String,
    pub tagline: String,
    pub problem_statement: String,
    pub target_users: String,
    pub core_features: Vec<String>,
    pub differentiator: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileContract {
    pub path: String,
    pub purpose: String,
    pub exports: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuildWave {
    pub wave_index: usize,
    pub label: String,
    pub files: Vec<FileContract>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DemoAction {
    pub step_name: String,
    pub selector: String,
    pub action: String, // "click" | "fill" | "wait"
    pub value: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArchitecturePlan {
    pub repo_name: String,
    pub stack: String,
    pub deploy_target: DeployTarget,
    pub install_command: String,
    pub build_command: String,
    pub start_command: String,
    pub app_port: u16,
    pub waves: Vec<BuildWave>,
    pub demo_actions: Vec<DemoAction>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewIssue {
    pub file_path: String,
    pub severity: String,
    pub description: String,
    pub fix_instruction: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewVerdict {
    pub approved: bool,
    pub summary: String,
    pub issues: Vec<ReviewIssue>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BuildStage {
    Initialized,
    Researched,
    Specified,
    Architected,
    BuiltWave(usize),
    Reviewed,
    CiDispatched,
    CiVerified,
    Deployed,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuildState {
    pub run_id: String,
    pub repo_name: String,
    pub track: Track,
    pub stage: BuildStage,
    pub retries: HashMap<String, u8>,
    pub research: Option<ResearchBrief>,
    pub spec_md: Option<String>,
    pub architecture: Option<ArchitecturePlan>,
    pub files: BTreeMap<String, String>,
    pub symbol_table: String,
    pub last_ci_log: Option<String>,
    pub demo_gif_committed: bool,
    pub live_url: Option<String>,
    pub release_video_url: Option<String>,
    pub error_reason: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl BuildState {
    pub fn new(run_id: String, track: Track) -> Self {
        Self {
            run_id,
            repo_name: String::new(),
            track,
            stage: BuildStage::Initialized,
            retries: HashMap::new(),
            research: None,
            spec_md: None,
            architecture: None,
            files: BTreeMap::new(),
            symbol_table: String::new(),
            last_ci_log: None,
            demo_gif_committed: false,
            live_url: None,
            release_video_url: None,
            error_reason: None,
            updated_at: Utc::now(),
        }
    }

    pub fn bump_retry(&mut self, key: &str, max: u8) -> bool {
        let count = self.retries.entry(key.to_string()).or_insert(0);
        if *count >= max {
            return false;
        }
        *count += 1;
        true
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LessonEntry {
    pub repo_name: String,
    pub track: Track,
    pub category: String,
    pub lesson: String,
    pub recorded_at: DateTime<Utc>,
}