use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{ArchitecturePlan, ReviewIssue};
use std::collections::{BTreeMap, BTreeSet};
use tracing::{info, warn};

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

    let issues_json = serde_json::to_string_pretty(issues).unwrap_or_else(|_| "[]".into());
    let ci_section = ci_log.unwrap_or("No CI log yet.");

    let mut target_paths = select_target_files(llm, &role, plan, files, &issues_json, ci_section).await?;
    target_paths.sort_by_key(|p| (repair_priority(p), p.clone()));
    target_paths.dedup();

    if target_paths.is_empty() {
        return Err("Repair agent could not identify any target files to fix".into());
    }

    info!(
        repo = %plan.repo_name,
        target_count = target_paths.len(),
        targets = ?target_paths,
        "Planned per-file repair pass"
    );

    let mut working_files = files.clone();
    let mut updated_files: BTreeMap<String, String> = BTreeMap::new();
    let total_files = target_paths.len();

    for (idx, target_path) in target_paths.iter().enumerate() {
        info!(
            repo = %plan.repo_name,
            file_index = idx + 1,
            total_files,
            path = %target_path,
            "Repairing file"
        );

        let current_target = working_files
            .get(target_path)
            .map(|s| s.as_str())
            .unwrap_or("(file does not exist yet — create it from scratch)");

        let context_bundle = build_context_bundle(&working_files, target_path);

        let user_prompt = format!(
            "Repository: {} ({})\nTarget File to Repair ({}/{}): `{}`\n\nIssues to Fix:\n{}\n\nCI Failure Log:\n{}\n\nCurrent Contents of `{}`:\n{}\n\nOther Repository Files (for exact import/export and type alignment):\n{}\n\nReturn ONLY the complete raw UTF-8 contents of `{}` with all defects fixed. Do NOT wrap in JSON and do NOT add any commentary.",
            plan.repo_name,
            plan.stack,
            idx + 1,
            total_files,
            target_path,
            issues_json,
            ci_section,
            target_path,
            current_target,
            context_bundle,
            target_path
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

            let extracted = extract_raw_file_content(&raw, target_path);
            if !extracted.trim().is_empty() {
                content = extracted;
                break;
            }
            warn!(path = %target_path, attempt, "Repair agent returned empty file content; retrying");
        }

        if content.trim().is_empty() {
            return Err(format!(
                "Repair agent returned empty content for '{}'",
                target_path
            ));
        }

        working_files.insert(target_path.clone(), content.clone());
        updated_files.insert(target_path.clone(), content);
    }

    Ok(updated_files)
}

async fn select_target_files(
    llm: &LlmGateway,
    role: &crate::core::role_loader::LoadedRole,
    plan: &ArchitecturePlan,
    files: &BTreeMap<String, String>,
    issues_json: &str,
    ci_section: &str,
) -> Result<Vec<String>, String> {
    let mut detected: BTreeSet<String> = BTreeSet::new();

    for (path, content) in files {
        if path.starts_with(".github/") || path == "SPEC.md" {
            continue;
        }
        let unclosed_braces = content.matches('{').count() != content.matches('}').count();
        if issues_json.contains(path) || ci_section.contains(path) || unclosed_braces {
            detected.insert(path.clone());
        }
    }

    let existing_list = files
        .keys()
        .filter(|p| !p.starts_with(".github/") && p.as_str() != "SPEC.md")
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");

    let plan_prompt = format!(
        "Repository: {} ({})\n\nExisting Repository Files:\n{}\n\nIssues to Fix:\n{}\n\nCI Failure Log:\n{}\n\nList ONLY the relative file paths (existing files to modify or missing files to create) required to resolve every issue and make `npm run build` pass. Output one file path per line, with no numbering, bullets, JSON, or explanations.",
        plan.repo_name, plan.stack, existing_list, issues_json, ci_section
    );

    if let Ok(raw_list) = llm
        .complete_text(
            &role.spec.name,
            role.spec.primary_bridge,
            role.spec.fallback_bridge,
            0.0,
            &role.system_prompt,
            &plan_prompt,
        )
        .await
    {
        for path in parse_path_list(&raw_list) {
            detected.insert(path);
        }
    }

    if detected.is_empty() {
        for fallback in ["package.json", "src/App.tsx", "src/main.tsx"] {
            if files.contains_key(fallback) {
                detected.insert(fallback.to_string());
            }
        }
    }

    Ok(detected.into_iter().take(24).collect())
}

fn parse_path_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if let Ok(arr) = serde_json::from_str::<Vec<String>>(trimmed) {
        return arr.into_iter().filter_map(|s| clean_rel_path(&s)).collect();
    }

    let mut out = Vec::new();
    for line in trimmed.lines() {
        let mut s = line.trim();
        if s.is_empty() || s.starts_with("```") {
            continue;
        }
        s = s.trim_start_matches(|c: char| c == '-' || c == '*' || c.is_ascii_digit() || c == '.' || c == ')').trim();
        s = s.trim_matches(|c: char| c == '`' || c == '"' || c == '\'' || c == ',').trim();
        if let Some(first_token) = s.split_whitespace().next() {
            if let Some(clean) = clean_rel_path(first_token) {
                out.push(clean);
            }
        }
    }
    out
}

fn clean_rel_path(candidate: &str) -> Option<String> {
    let c = candidate
        .trim()
        .trim_matches(|ch: char| ch == '`' || ch == '"' || ch == '\'' || ch == ',')
        .trim_start_matches("./");
    if c.is_empty()
        || c.starts_with('/')
        || c.contains("..")
        || c.contains(' ')
        || c.starts_with(".github/")
        || c == "SPEC.md"
        || !c.contains('.')
    {
        return None;
    }
    Some(c.to_string())
}

fn repair_priority(path: &str) -> u8 {
    if matches!(path, "package.json" | "tsconfig.json" | "vite.config.ts" | "index.html") {
        0
    } else if path.starts_with("src/types/") {
        1
    } else if path.starts_with("src/data/") {
        2
    } else if path.starts_with("src/engine/") {
        3
    } else if path.starts_with("src/hooks/") || path.starts_with("src/context/") {
        4
    } else if path.starts_with("src/components/") {
        5
    } else {
        6
    }
}

fn build_context_bundle(files: &BTreeMap<String, String>, target_path: &str) -> String {
    let target_is_css = target_path.ends_with(".css");
    let mut keys: Vec<&String> = files
        .keys()
        .filter(|p| {
            let s = p.as_str();
            s != target_path
                && !s.starts_with(".github/")
                && s != "SPEC.md"
                && (target_is_css || !s.ends_with(".css"))
        })
        .collect();

    keys.sort_by_key(|p| (repair_priority(p), (*p).clone()));

    let mut bundle = String::new();
    const MAX_TOTAL_CHARS: usize = 95_000;
    const MAX_SINGLE_FILE_CHARS: usize = 20_000;

    for path in keys {
        if bundle.len() >= MAX_TOTAL_CHARS {
            break;
        }
        let content = &files[path];
        if content.len() <= MAX_SINGLE_FILE_CHARS {
            bundle.push_str(&format!("\n--- FILE: {path} ---\n{content}\n"));
        } else {
            let snippet: String = content.chars().take(MAX_SINGLE_FILE_CHARS).collect();
            bundle.push_str(&format!(
                "\n--- FILE: {path} (truncated to first {MAX_SINGLE_FILE_CHARS} chars) ---\n{snippet}\n"
            ));
        }
    }

    bundle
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