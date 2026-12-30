use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::ResearchBrief;

pub async fn run(llm: &LlmGateway, brief: &ResearchBrief) -> Result<String, String> {
    let role = load_role(
        "spec_writer.toml",
        include_str!("../../roles/spec_writer.toml"),
        include_str!("../../prompts/spec_writer.md"),
    );

    let user_prompt = format!(
        "Write a complete technical specification (`SPEC.md`) for this product brief:\n\n{}",
        serde_json::to_string_pretty(brief).map_err(|e| e.to_string())?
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