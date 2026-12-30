use crate::core::llm_gateway::LlmGateway;
use crate::core::role_loader::load_role;
use crate::state::{LessonEntry, ResearchBrief, Track};
use serde_json::json;

pub async fn run(
    llm: &LlmGateway,
    track: Track,
    existing_repos: &[String],
    lessons: &[LessonEntry],
) -> Result<ResearchBrief, String> {
    let role = load_role(
        "researcher.toml",
        include_str!("../../roles/researcher.toml"),
        include_str!("../../prompts/researcher.md"),
    );

    let lessons_text = if lessons.is_empty() {
        "None yet.".to_string()
    } else {
        lessons
            .iter()
            .rev()
            .take(8)
            .map(|l| format!("- [{}] {}", l.category, l.lesson))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let schema_hint = json!({
        "track": track.label(),
        "repo_name": "kebab-case-repo-name",
        "title": "Product Title",
        "tagline": "One-sentence pitch",
        "problem_statement": "Concrete problem solved",
        "target_users": "Specific user segment",
        "core_features": ["Feature 1", "Feature 2", "Feature 3"],
        "differentiator": "Why this stands out"
    });

    let user_prompt = format!(
        "Target Track: {}\nExisting GitHub Repos (DO NOT reuse names): {:?}\n\nLessons from prior builds:\n{}\n\nReturn JSON matching this exact schema:\n{}",
        track.label(),
        existing_repos,
        lessons_text,
        serde_json::to_string_pretty(&schema_hint).unwrap()
    );

    let mut brief: ResearchBrief = llm
        .complete_json(
            &role.spec.name,
            role.spec.primary_bridge,
            role.spec.fallback_bridge,
            role.spec.temperature,
            &role.system_prompt,
            &user_prompt,
        )
        .await?;

    brief.track = track;
    brief.repo_name = sanitize_repo_name(&brief.repo_name);
    Ok(brief)
}

fn sanitize_repo_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "autonomous-studio-app".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}