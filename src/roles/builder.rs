use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{ArchitecturePlan, BuildWave};
use std::collections::BTreeMap;
use tracing::info;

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

    let demo_json = serde_json::to_string_pretty(&plan.demo_actions).map_err(|e| e.to_string())?;
    let mut all_files: BTreeMap<String, String> = BTreeMap::new();
    let mut running_symbols = symbol_table.to_string();

    let batches: Vec<_> = wave.files.chunks(2).collect();
    let total_batches = batches.len();

    for (batch_idx, file_chunk) in batches.iter().enumerate() {
        let contracts_json =
            serde_json::to_string_pretty(file_chunk).map_err(|e| e.to_string())?;

        info!(
            repo = %plan.repo_name,
            wave = wave.wave_index,
            batch = batch_idx + 1,
            total_batches,
            "Building wave file batch"
        );

        let user_prompt = format!(
            "Repository: {}\nStack: {}\nWave {} ({}) — Batch {}/{}\n\nExisting Symbol Table:\n{}\n\nRequired Playwright Demo Selectors (must appear in UI):\n{}\n\nSpecification:\n{}\n\nGenerate ONLY the files in this batch contract:\n{}\n\nReturn ONLY a valid JSON object mapping file path -> full file content.",
            plan.repo_name,
            plan.stack,
            wave.wave_index,
            wave.label,
            batch_idx + 1,
            total_batches,
            if running_symbols.is_empty() {
                "(none yet)"
            } else {
                running_symbols.as_str()
            },
            demo_json,
            spec_md,
            contracts_json
        );

        let batch_files = llm
            .complete_json::<BTreeMap<String, String>>(
                &role.spec.name,
                role.spec.primary_bridge,
                role.spec.fallback_bridge,
                role.spec.temperature,
                &role.system_prompt,
                &user_prompt,
            )
            .await?;

        for (path, content) in batch_files {
            running_symbols.push_str(&format!("\n- `{}` ({} lines)", path, content.lines().count()));
            all_files.insert(path, content);
        }
    }

    Ok(all_files)
}