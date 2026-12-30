use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{ArchitecturePlan, BuildWave};
use std::collections::BTreeMap;

pub async fn build_wave(
    llm: &LlmGateway,
    spec_md: &str,
    plan: &ArchitecturePlan,
    wave: &BuildWave,
    symbol_table: &str,
) -> Result<BTreeMap<String, String>, String> {
    let role = load_role(
        "builder.toml",
        include_str!("../../roles/builder.toml"),
        include_str!("../../prompts/builder.md"),
    );

    let contracts_json = serde_json::to_string_pretty(&wave.files).map_err(|e| e.to_string())?;
    let demo_json = serde_json::to_string_pretty(&plan.demo_actions).map_err(|e| e.to_string())?;

    let user_prompt = format!(
        "Repository: {}\nStack: {}\nWave {}: {}\n\nExisting Symbol Table:\n{}\n\nRequired Playwright Demo Selectors (must appear in UI):\n{}\n\nSpecification:\n{}\n\nGenerate ALL files in this wave contract:\n{}\n\nReturn ONLY a JSON object mapping file path -> full file content.",
        plan.repo_name,
        plan.stack,
        wave.wave_index,
        wave.label,
        if symbol_table.is_empty() { "(none yet)" } else { symbol_table },
        demo_json,
        spec_md,
        contracts_json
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