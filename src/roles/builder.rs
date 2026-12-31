use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{ArchitecturePlan, BuildWave};
use std::collections::BTreeMap;
use tracing::{info, warn};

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
    let total_files = wave.files.len();

    for (file_idx, file_spec) in wave.files.iter().enumerate() {
        let contract_json =
            serde_json::to_string_pretty(file_spec).map_err(|e| e.to_string())?;

        info!(
            repo = %plan.repo_name,
            wave = wave.wave_index,
            file_index = file_idx + 1,
            total_files,
            path = %file_spec.path,
            "Building wave file"
        );

        let user_prompt = format!(
            "Repository: {}\nStack: {}\nWave {} ({}) - File {}/{}: `{}`\n\nExisting Symbol Table:\n{}\n\nRequired Playwright Demo Selectors (must appear in UI):\n{}\n\nSpecification:\n{}\n\nFile Contract:\n{}\n\nReturn ONLY the raw UTF-8 contents of `{}` with no JSON wrapper and no surrounding explanation.",
            plan.repo_name,
            plan.stack,
            wave.wave_index,
            wave.label,
            file_idx + 1,
            total_files,
            file_spec.path,
            if running_symbols.is_empty() {
                "(none yet)"
            } else {
                running_symbols.as_str()
            },
            demo_json,
            spec_md,
            contract_json,
            file_spec.path
        );

        let mut content = String::new();
        for attempt in 1..=2 {
            let raw = llm
                .complete_text(
                    &role.spec.name,
                    role.spec.primary_bridge,
                    role.spec.fallback_bridge,
                    role.spec.temperature,
                    &role.system_prompt,
                    &user_prompt,
                )
                .await?;

            let extracted = extract_raw_file_content(&raw, &file_spec.path);
            if !extracted.trim().is_empty() {
                content = extracted;
                break;
            }
            warn!(path = %file_spec.path, attempt, "Builder returned empty file content; retrying");
        }

        if content.trim().is_empty() {
            return Err(format!(
                "Builder returned empty content for '{}'",
                file_spec.path
            ));
        }

        running_symbols.push_str(&format!(
            "\n- `{}` ({} lines)",
            file_spec.path,
            content.lines().count()
        ));
        all_files.insert(file_spec.path.clone(), content);
    }

    Ok(all_files)
}

fn extract_raw_file_content(raw: &str, expected_path: &str) -> String {
    let trimmed = raw.trim();

    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        if let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(trimmed) {
            if let Some(exact) = map.get(expected_path) {
                return exact.clone();
            }
            if let Some((_, first_val)) = map.into_iter().next() {
                return first_val;
            }
        }
    }

    if trimmed.starts_with("```") {
        if let Some(nl_idx) = trimmed.find('\n') {
            let body = &trimmed[nl_idx + 1..];
            let cleaned = body.trim_end();
            let cleaned = cleaned.strip_suffix("```").unwrap_or(cleaned);
            return cleaned.trim_end().to_string();
        }
    } else if trimmed.ends_with("```") {
        if let Some(fence_idx) = trimmed.find("```") {
            let after_fence = &trimmed[fence_idx + 3..];
            if let Some(nl_idx) = after_fence.find('\n') {
                let body = &after_fence[nl_idx + 1..];
                if let Some(end_idx) = body.rfind("```") {
                    return body[..end_idx].trim_end().to_string();
                }
            }
        }
    }

    trimmed.to_string()
}