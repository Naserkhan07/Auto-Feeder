use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{ArchitecturePlan, ResearchBrief};
use serde_json::json;

pub async fn run(
    llm: &LlmGateway,
    brief: &ResearchBrief,
    spec_md: &str,
) -> Result<ArchitecturePlan, String> {
    let role = load_role(
        "architect.toml",
        include_str!("../../roles/architect.toml"),
        include_str!("../../prompts/architect.md"),
    );

    let schema_example = json!({
        "repo_name": brief.repo_name,
        "stack": "Vite + React 18 + TypeScript",
        "deploy_target": "vercel",
        "install_command": "npm install",
        "build_command": "npm run build",
        "start_command": "npm run preview -- --host 0.0.0.0 --port 4173",
        "app_port": 4173,
        "waves": [
            {
                "wave_index": 0,
                "label": "Project scaffold and Vite configuration",
                "files": [
                    {
                        "path": "package.json",
                        "purpose": "Dependencies and build/preview scripts",
                        "exports": []
                    }
                ]
            }
        ],
        "demo_actions": [
            {
                "step_name": "Load sample scenario",
                "selector": "[data-testid=\"run-demo-btn\"]",
                "action": "click",
                "value": null
            }
        ]
    });

    let user_prompt = format!(
        "Product Brief:\n{}\n\nTechnical Specification:\n{}\n\nDesign the build waves and demo actions. Return ONLY JSON matching:\n{}",
        serde_json::to_string_pretty(brief).unwrap(),
        spec_md,
        serde_json::to_string_pretty(&schema_example).unwrap()
    );

    let mut plan: ArchitecturePlan = llm
        .complete_json(
            &role.spec.name,
            role.spec.primary_bridge,
            role.spec.fallback_bridge,
            role.spec.temperature,
            &role.system_prompt,
            &user_prompt,
        )
        .await?;

    plan.repo_name = brief.repo_name.clone();
    if plan.app_port == 0 {
        plan.app_port = 4173;
    }
    Ok(plan)
}