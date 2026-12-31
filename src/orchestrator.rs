use crate::config::AppConfig;
use crate::core::{llm_gateway::LlmGateway, static_verifier, symbol_packer};
use crate::deploy::vercel::VercelDeployer;
use crate::github::client::GitHubClient;
use crate::roles::{
    architect, builder, release_publisher, repair_agent, researcher, reviewer, spec_writer,
};
use crate::state::{
    ArchitecturePlan, BuildStage, BuildState, DeployTarget, LessonEntry, ReviewIssue, Track,
};
use chrono::Utc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::time::sleep;
use tracing::{error, info, warn};
use uuid::Uuid;

#[derive(Clone, Debug, Default)]
pub struct TriggerOptions {
    pub track: Option<Track>,
    pub resume_run_id: Option<String>,
    pub resume_latest: bool,
}

pub struct Orchestrator {
    config: AppConfig,
    llm: LlmGateway,
    github: GitHubClient,
    vercel: VercelDeployer,
    running: Arc<AtomicBool>,
}

struct RunningGuard(Arc<AtomicBool>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Orchestrator {
    pub fn new(config: AppConfig) -> Self {
        let llm = LlmGateway::new(config.clone());
        let github = GitHubClient::new(&config);
        let vercel = VercelDeployer::new(&config);

        Self {
            config,
            llm,
            github,
            vercel,
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn try_acquire_run(&self) -> bool {
        self.running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub fn github(&self) -> &GitHubClient {
        &self.github
    }

    /// Runs the full autonomous pipeline; expects `try_acquire_run()` to have succeeded.
    pub async fn run_pipeline(&self, opts: TriggerOptions) -> Result<BuildState, String> {
        let _guard = RunningGuard(self.running.clone());

        let mut state = self.init_or_resume_state(&opts).await;
        info!(
            run_id = %state.run_id,
            track = state.track.label(),
            stage = ?state.stage,
            "Starting factory pipeline"
        );

        if let Err(err) = self.execute_stages(&mut state).await {
            error!(run_id = %state.run_id, error = %err, "Pipeline failed");
            state.stage = BuildStage::Failed;
            state.error_reason = Some(err.clone());
            state.updated_at = Utc::now();
            let _ = self.github.save_checkpoint(&state).await;
            let _ = self
                .github
                .append_lessons(vec![LessonEntry {
                    repo_name: if state.repo_name.is_empty() {
                        "uninitialized".to_string()
                    } else {
                        state.repo_name.clone()
                    },
                    track: state.track,
                    category: "pipeline_failure".to_string(),
                    lesson: err.chars().take(240).collect(),
                    recorded_at: Utc::now(),
                }])
                .await;
            return Err(err);
        }

        Ok(state)
    }

    async fn init_or_resume_state(&self, opts: &TriggerOptions) -> BuildState {
        if let Some(ref run_id) = opts.resume_run_id {
            if let Some(loaded) = self.github.load_checkpoint(Some(run_id)).await {
                info!(run_id = %loaded.run_id, "Resumed checkpoint by run_id");
                return loaded;
            }
        }
        if opts.resume_latest {
            if let Some(mut loaded) = self.github.load_checkpoint(None).await {
                if loaded.stage != BuildStage::Deployed {
                    if loaded.stage == BuildStage::Failed {
                        loaded.stage = if let Some(ref plan) = loaded.architecture {
                            let mut last_done_wave = None;
                            for w in &plan.waves {
                                if !w.files.is_empty()
                                    && w.files.iter().all(|f| loaded.files.contains_key(&f.path))
                                {
                                    last_done_wave = Some(w.wave_index);
                                } else {
                                    break;
                                }
                            }
                            if let Some(w_idx) = last_done_wave {
                                BuildStage::BuiltWave(w_idx)
                            } else {
                                BuildStage::Architected
                            }
                        } else if loaded.spec_md.is_some() {
                            BuildStage::Specified
                        } else if loaded.research.is_some() {
                            BuildStage::Researched
                        } else {
                            BuildStage::Initialized
                        };
                        loaded.error_reason = None;
                        loaded.retries.clear();
                    }
                    info!(run_id = %loaded.run_id, stage = ?loaded.stage, "Resumed incomplete latest checkpoint");
                    return loaded;
                }
            }
        }

        let track = match opts.track {
            Some(t) => t,
            None => self
                .github
                .load_checkpoint(None)
                .await
                .map(|prev| prev.track.next())
                .unwrap_or(Track::HiringInfra),
        };

        BuildState::new(Uuid::new_v4().to_string(), track)
    }

    async fn execute_stages(&self, state: &mut BuildState) -> Result<(), String> {
        // 1. Researcher
        if state.stage == BuildStage::Initialized {
            let existing_repos = self.github.list_owned_repos().await;
            let lessons = self.github.load_lessons().await;
            let mut brief =
                researcher::run(&self.llm, state.track, &existing_repos, &lessons).await?;

            if existing_repos.iter().any(|r| r.eq_ignore_ascii_case(&brief.repo_name)) {
                let suffix = &state.run_id[..6];
                brief.repo_name = format!("{}-{suffix}", brief.repo_name);
            }

            state.repo_name = brief.repo_name.clone();
            state.research = Some(brief);
            state.stage = BuildStage::Researched;
            state.updated_at = Utc::now();
            self.github.save_checkpoint(state).await?;
        }

        let brief = state
            .research
            .clone()
            .ok_or_else(|| "Missing ResearchBrief in state".to_string())?;

        // 2. Spec Writer
        if state.stage == BuildStage::Researched {
            let spec_md = spec_writer::run(&self.llm, &brief).await?;
            state.files.insert("SPEC.md".to_string(), spec_md.clone());
            state.spec_md = Some(spec_md);
            state.stage = BuildStage::Specified;
            state.updated_at = Utc::now();
            self.github.save_checkpoint(state).await?;
        }

        let spec_md = state
            .spec_md
            .clone()
            .ok_or_else(|| "Missing SPEC.md in state".to_string())?;

        // 3. Architect
        if state.stage == BuildStage::Specified {
            let plan = architect::run(&self.llm, &brief, &spec_md).await?;
            state.architecture = Some(plan);
            state.stage = BuildStage::Architected;
            state.updated_at = Utc::now();
            self.github.save_checkpoint(state).await?;
        }

        let plan = state
            .architecture
            .clone()
            .ok_or_else(|| "Missing ArchitecturePlan in state".to_string())?;

        // 4. Wave Builder
        let next_wave_idx = match state.stage {
            BuildStage::Architected => Some(0),
            BuildStage::BuiltWave(w) => Some(w + 1),
            _ => None,
        };

        if let Some(start_idx) = next_wave_idx {
            for wave in &plan.waves {
                if wave.wave_index < start_idx {
                    continue;
                }
                info!(
                    repo = %state.repo_name,
                    wave = wave.wave_index,
                    label = %wave.label,
                    "Building code wave"
                );
                let generated = builder::build_wave(
                    &self.llm,
                    &spec_md,
                    &plan,
                    wave,
                    &state.symbol_table,
                )
                .await?;

                for (path, content) in generated {
                    state.files.insert(path, content);
                }
                state.symbol_table = symbol_packer::build_symbol_table(&state.files);
                state.stage = BuildStage::BuiltWave(wave.wave_index);
                state.updated_at = Utc::now();
                self.github.save_checkpoint(state).await?;
            }
        }

        // 5. Static Verifier + Reviewer + Repair Loop
        if matches!(state.stage, BuildStage::BuiltWave(_)) {
            loop {
                let static_issues = static_verifier::verify_generated_repo(
                    &plan,
                    &state.files,
                    &self.config.known_secrets(),
                );
                let verdict =
                    reviewer::run(&self.llm, &plan, &state.files, &static_issues).await?;

                if verdict.approved {
                    info!(repo = %state.repo_name, "Code review approved");
                    break;
                }

                if !state.bump_retry("review_repair", 2) {
                    warn!(
                        repo = %state.repo_name,
                        issues = verdict.issues.len(),
                        "Max review repairs reached; proceeding to CI verification"
                    );
                    break;
                }

                info!(
                    repo = %state.repo_name,
                    issues = verdict.issues.len(),
                    "Running repair agent on review findings"
                );
                let fixed = repair_agent::fix_issues(
                    &self.llm,
                    &plan,
                    &state.files,
                    &verdict.issues,
                    None,
                )
                .await?;

                for (path, content) in fixed {
                    state.files.insert(path, content);
                }
                state.symbol_table = symbol_packer::build_symbol_table(&state.files);
                state.updated_at = Utc::now();
                self.github.save_checkpoint(state).await?;
            }

            state.stage = BuildStage::Reviewed;
            state.updated_at = Utc::now();
            self.github.save_checkpoint(state).await?;
        }

        // 6. Push to GitHub + CI Verification + Playwright Video Release
        if matches!(state.stage, BuildStage::Reviewed | BuildStage::CiDispatched) {
            self.github
                .ensure_repo(&state.repo_name, &brief.tagline)
                .await?;

            let workflow_yaml = render_ci_and_demo_workflow(&plan);
            state.files.insert(
                ".github/workflows/verify-and-demo.yml".to_string(),
                workflow_yaml,
            );

            self.github
                .push_files_tree(
                    &state.repo_name,
                    &state.files,
                    "feat: initial autonomous build with CI & Playwright demo",
                )
                .await?;

            state.stage = BuildStage::CiDispatched;
            state.updated_at = Utc::now();
            self.github.save_checkpoint(state).await?;

            loop {
                let ci_result = self.wait_for_ci_run(&state.repo_name).await;
                match ci_result {
                    Ok(()) => {
                        state.stage = BuildStage::CiVerified;
                        state.release_video_url =
                            self.github.latest_release_video_url(&state.repo_name).await;
                        state.updated_at = Utc::now();
                        self.github.save_checkpoint(state).await?;
                        break;
                    }
                    Err(ci_log) => {
                        state.last_ci_log = Some(ci_log.clone());
                        if !state.bump_retry("ci_repair", 5) {
                            return Err(format!("CI failed after max retries:\n{ci_log}"));
                        }
                        warn!(repo = %state.repo_name, "CI failed; invoking repair agent");
                        let ci_issue = vec![ReviewIssue {
                            file_path: "CI_BUILD".to_string(),
                            severity: "critical".to_string(),
                            description: "GitHub Actions build/verification failed.".to_string(),
                            fix_instruction: "Fix the TypeScript/Vite build or runtime errors shown in the CI failure log.".to_string(),
                        }];
                        let fixed = repair_agent::fix_issues(
                            &self.llm,
                            &plan,
                            &state.files,
                            &ci_issue,
                            Some(&ci_log),
                        )
                        .await?;

                        for (path, content) in fixed {
                            state.files.insert(path, content);
                        }
                        state.symbol_table = symbol_packer::build_symbol_table(&state.files);
                        self.github
                            .push_files_tree(
                                &state.repo_name,
                                &state.files,
                                "fix: automated CI repair",
                            )
                            .await?;
                        state.updated_at = Utc::now();
                        self.github.save_checkpoint(state).await?;
                    }
                }
            }
        }

        // 7. Vercel Deployment + README Publication
        if state.stage == BuildStage::CiVerified {
            if plan.deploy_target == DeployTarget::Vercel {
                let live_url = self
                    .vercel
                    .deploy_files(&state.repo_name, &state.files)
                    .await?;
                state.live_url = Some(live_url);
            }

            let video_url = self.github.latest_release_video_url(&state.repo_name).await;
            state.release_video_url = video_url.clone();

            let repo_url = format!(
                "https://github.com/{}/{}",
                self.github.owner(),
                state.repo_name
            );
            let readme = release_publisher::generate_readme(
                &self.llm,
                &brief,
                &plan,
                &repo_url,
                state.live_url.as_deref(),
                video_url.as_deref(),
            )
            .await?;

            state.files.insert("README.md".to_string(), readme);
            self.github
                .push_files_tree(
                    &state.repo_name,
                    &state.files,
                    "docs: publish README with live demo and release video",
                )
                .await?;

            state.stage = BuildStage::Deployed;
            state.updated_at = Utc::now();
            self.github.save_checkpoint(state).await?;

            let _ = self
                .github
                .append_lessons(vec![LessonEntry {
                    repo_name: state.repo_name.clone(),
                    track: state.track,
                    category: "shipped".to_string(),
                    lesson: format!(
                        "Shipped '{}' ({}) cleanly to {}",
                        brief.title,
                        plan.stack,
                        state.live_url.as_deref().unwrap_or("GitHub")
                    ),
                    recorded_at: Utc::now(),
                }])
                .await;
        }

        Ok(())
    }

    async fn wait_for_ci_run(&self, repo: &str) -> Result<(), String> {
        // Give GitHub Actions a moment to register the push event
        sleep(Duration::from_secs(10)).await;

        for _ in 0..28 {
            if let Ok(Some(run)) = self.github.latest_workflow_run(repo).await {
                if run.status == "completed" {
                    return match run.conclusion.as_deref() {
                        Some("success") => {
                            info!(repo, run_id = run.id, "GitHub Actions CI passed");
                            Ok(())
                        }
                        other => {
                            warn!(repo, run_id = run.id, conclusion = ?other, "GitHub Actions CI failed");
                            let logs = self
                                .github
                                .fetch_failed_job_logs(repo, run.id)
                                .await
                                .unwrap_or_else(|_| format!("Workflow failed ({other:?}): {}", run.html_url));
                            Err(logs)
                        }
                    };
                }
            }
            sleep(Duration::from_secs(15)).await;
        }

        Err("Timed out waiting for GitHub Actions CI run to finish".to_string())
    }
}

fn render_ci_and_demo_workflow(plan: &ArchitecturePlan) -> String {
    let actions_json = serde_json::to_string(&plan.demo_actions).unwrap_or_else(|_| "[]".into());
    format!(
        r###"name: Verify Build & Record Demo

on:
  push:
    branches: [main]
  workflow_dispatch:

permissions:
  contents: write

jobs:
  build-and-demo:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - uses: actions/setup-node@v4
        with:
          node-version: "20"

      - name: Install dependencies
        run: {install_cmd}

      - name: Build application
        run: {build_cmd}

      - name: Install Playwright & ffmpeg
        run: |
          sudo apt-get update && sudo apt-get install -y ffmpeg
          npm install --no-save playwright
          npx playwright install chromium

      - name: Record Playwright Walkthrough
        env:
          DEMO_ACTIONS: '{actions_json}'
          APP_PORT: "{port}"
        run: |
          {start_cmd} &
          SERVER_PID=$!
          trap "kill $SERVER_PID 2>/dev/null || true" EXIT

          for i in $(seq 1 30); do
            if curl -sf "http://127.0.0.1:${{APP_PORT}}" >/dev/null; then
              break
            fi
            sleep 1
          done

          cat << 'EOF' > record_demo.mjs
          import {{ chromium }} from 'playwright';
          import fs from 'fs';

          const actions = JSON.parse(process.env.DEMO_ACTIONS || '[]');
          const port = process.env.APP_PORT || '4173';
          fs.mkdirSync('demo-raw', {{ recursive: true }});

          const browser = await chromium.launch();
          const context = await browser.newContext({{
            viewport: {{ width: 1280, height: 720 }},
            recordVideo: {{ dir: 'demo-raw', size: {{ width: 1280, height: 720 }} }}
          }});
          const page = await context.newPage();
          await page.goto(`http://127.0.0.1:${{port}}`, {{ waitUntil: 'networkidle', timeout: 30000 }});
          await page.waitForTimeout(1500);

          for (const step of actions) {{
            try {{
              if (step.action === 'click') {{
                await page.locator(step.selector).first().click({{ timeout: 5000 }});
              }} else if (step.action === 'fill') {{
                await page.locator(step.selector).first().fill(step.value || 'Sample Input', {{ timeout: 5000 }});
              }} else if (step.action === 'wait') {{
                await page.waitForTimeout(1200);
              }}
              await page.waitForTimeout(1000);
            }} catch (e) {{
              console.log('Skipping optional demo step:', step.step_name, e.message);
            }}
          }}

          await page.waitForTimeout(1500);
          await context.close();
          await browser.close();
          EOF

          node record_demo.mjs
          WEBM_FILE=$(find demo-raw -name "*.webm" | head -n 1)
          if [ -n "$WEBM_FILE" ]; then
            ffmpeg -y -i "$WEBM_FILE" -c:v libx264 -pix_fmt yuv420p -movflags +faststart demo.mp4
          fi

      - name: Publish Demo Video Release
        if: hashFiles('demo.mp4') != ''
        uses: softprops/action-gh-release@v2
        with:
          tag_name: v1.0.${{ github.run_number }}
          name: Demo Release v1.0.${{ github.run_number }}
          files: demo.mp4
"###,
        install_cmd = plan.install_command,
        build_cmd = plan.build_command,
        start_cmd = plan.start_command,
        port = plan.app_port,
        actions_json = actions_json.replace('\'', "'\\''"),
    )
}