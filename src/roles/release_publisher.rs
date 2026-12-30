use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{ArchitecturePlan, ResearchBrief};

pub async fn generate_readme(
    llm: &LlmGateway,
    brief: &ResearchBrief,
    plan: &ArchitecturePlan,
    repo_url: &str,
    live_url: Option<&str>,
    video_url: Option<&str>,
) -> Result<String, String> {
    let role = load_role(
        "release_publisher.toml",
        include_str!("../../roles/release_publisher.toml"),
        include_str!("../../prompts/release_publisher.md"),
    );

    let user_prompt = format!(
        "Generate a polished README.md for this shipped project:\n- Title: {}\n- Tagline: {}\n- Problem: {}\n- Features: {:?}\n- Stack: {}\n- GitHub URL: {}\n- Live Vercel URL: {}\n- Demo Video Asset URL: {}\n- Install: `{}`\n- Build: `{}`\n\nReturn ONLY Markdown.",
        brief.title,
        brief.tagline,
        brief.problem_statement,
        brief.core_features,
        plan.stack,
        repo_url,
        live_url.unwrap_or("Pending deployment"),
        video_url.unwrap_or("See GitHub Releases"),
        plan.install_command,
        plan.build_command
    );

    llm.complete_text(
        &role.spec.name,
        role.spec.primary_bridge,
        role.spec.fallback_bridge,
        role.spec.temperature,
        &role.system_prompt,
        &user_prompt,
    )
    .await
}