use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{ArchitecturePlan, ReviewIssue};
use std::collections::BTreeMap;

pub async fn fix_issues(
    llm: &LlmGateway,
    plan: &ArchitecturePlan,
    files: &BTreeMap<String, String>,
    issues: &[ReviewIssue],
    ci_log: Option<&str>,
) -> Result<BTreeMap<String, String>, String> {
    let role = load_role(
        "repair_agent.toml",
        include_str!("../../roles/repair_agent.toml"),
        include_str!("../../prompts/repair_agent.md"),
    );

    let mut bundle = String::new();
    for (path, content) in files {
        if path.starts_with(".github/") {
            continue;
        }
        bundle.push_str(&format!("\n--- FILE: {path} ---\n{content}\n"));
    }

    let issues_json = serde_json::to_string_pretty(issues).unwrap_or_else(|_| "[]".into());
    let ci_section = ci_log.unwrap_or("No CI log yet.");

    let user_prompt = format!(
        "Repository: {} ({})\n\nIssues to Fix:\n{}\n\nCI Failure Log:\n{}\n\nCurrent Repository Files:\n{}\n\nReturn ONLY a JSON object mapping fixed file paths to their complete updated contents.",
        plan.repo_name,
        plan.stack,
        issues_json,
        ci_section,
        bundle
    );

    llm.complete_json::<BTreeMap<String, String>>(
        &role.spec.name,
        role.spec.primary_bridge,
        role.spec.fallback_bridge,
        role.spec.temperature,
        &role.system_prompt,
        &user_prompt,
    )
    .await
}