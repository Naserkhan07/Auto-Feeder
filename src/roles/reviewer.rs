use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{ArchitecturePlan, ReviewIssue, ReviewVerdict};
use std::collections::BTreeMap;

pub async fn run(
    llm: &LlmGateway,
    plan: &ArchitecturePlan,
    files: &BTreeMap<String, String>,
    static_issues: &[ReviewIssue],
) -> Result<ReviewVerdict, String> {
    let role = load_role(
        "reviewer.toml",
        include_str!("../../roles/reviewer.toml"),
        include_str!("../../prompts/reviewer.md"),
    );

    let mut bundle = String::new();
    for (path, content) in files {
        if path.starts_with(".github/") {
            continue;
        }
        bundle.push_str(&format!("\n--- FILE: {path} ---\n{content}\n"));
    }

    let static_json = serde_json::to_string_pretty(static_issues).unwrap_or_else(|_| "[]".into());
    let demo_json = serde_json::to_string_pretty(&plan.demo_actions).unwrap_or_else(|_| "[]".into());

    let user_prompt = format!(
        "Architecture Stack: {}\nRequired Demo Actions:\n{}\n\nStatic Verifier Findings:\n{}\n\nRepository Files:\n{}\n\nAudit the codebase and return JSON matching ReviewVerdict.",
        plan.stack,
        demo_json,
        static_json,
        bundle
    );

    let mut verdict: ReviewVerdict = llm
        .complete_json(
            &role.spec.name,
            role.spec.primary_bridge,
            role.spec.fallback_bridge,
            role.spec.temperature,
            &role.system_prompt,
            &user_prompt,
        )
        .await?;

    if !static_issues.is_empty() {
        verdict.approved = false;
        verdict.issues.extend_from_slice(static_issues);
    }

    Ok(verdict)
}