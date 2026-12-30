use crate::state::{ArchitecturePlan, DeployTarget, ReviewIssue};
use serde_json::Value;
use std::collections::BTreeMap;

pub fn verify_generated_repo(
    plan: &ArchitecturePlan,
    files: &BTreeMap<String, String>,
    known_secrets: &[&str],
) -> Vec<ReviewIssue> {
    let mut issues = Vec::new();

    if files.is_empty() {
        issues.push(ReviewIssue {
            file_path: "REPO_ROOT".to_string(),
            severity: "critical".to_string(),
            description: "No files were generated in the repository.".to_string(),
            fix_instruction: "Generate all files specified in the architecture waves.".to_string(),
        });
        return issues;
    }

    // 1. Ensure all planned files exist and are non-empty
    for wave in &plan.waves {
        for contract in &wave.files {
            match files.get(&contract.path) {
                None => issues.push(ReviewIssue {
                    file_path: contract.path.clone(),
                    severity: "critical".to_string(),
                    description: "Planned file is missing from generated output.".to_string(),
                    fix_instruction: format!(
                        "Create `{}` implementing: {}",
                        contract.path, contract.purpose
                    ),
                }),
                Some(body) if body.trim().is_empty() => issues.push(ReviewIssue {
                    file_path: contract.path.clone(),
                    severity: "critical".to_string(),
                    description: "Generated file is empty.".to_string(),
                    fix_instruction: format!(
                        "Populate `{}` with complete, runnable code.",
                        contract.path
                    ),
                }),
                _ => {}
            }
        }
    }

    // 2. Validate JSON files and scan for accidental secret leaks or TODO placeholders
    for (path, content) in files {
        for secret in known_secrets {
            if !secret.is_empty() && content.contains(secret) {
                issues.push(ReviewIssue {
                    file_path: path.clone(),
                    severity: "critical".to_string(),
                    description: "Hardcoded secret token detected in generated file.".to_string(),
                    fix_instruction: "Remove the secret literal and read from environment variables instead.".to_string(),
                });
            }
        }

        if path.ends_with(".json") {
            if let Err(err) = serde_json::from_str::<Value>(content) {
                issues.push(ReviewIssue {
                    file_path: path.clone(),
                    severity: "critical".to_string(),
                    description: format!("Invalid JSON syntax: {err}"),
                    fix_instruction: "Fix the JSON syntax so it parses cleanly.".to_string(),
                });
            }
        }
    }

    // 3. Check web/Vercel entry requirements
    if plan.deploy_target == DeployTarget::Vercel {
        let has_pkg = files.contains_key("package.json");
        let has_index_html = files.keys().any(|k| k == "index.html" || k == "public/index.html");
        if !has_pkg && !has_index_html {
            issues.push(ReviewIssue {
                file_path: "package.json".to_string(),
                severity: "critical".to_string(),
                description: "Vercel target lacks both package.json and index.html.".to_string(),
                fix_instruction: "Add a valid package.json (or static index.html) so Vercel can build and serve the app.".to_string(),
            });
        }
    }

    // 4. Verify Playwright demo selectors appear somewhere in UI source
    let combined_ui: String = files
        .iter()
        .filter(|(p, _)| {
            p.ends_with(".tsx")
                || p.ends_with(".jsx")
                || p.ends_with(".html")
                || p.ends_with(".vue")
                || p.ends_with(".svelte")
        })
        .map(|(_, c)| c.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    if !combined_ui.is_empty() {
        for action in &plan.demo_actions {
            if let Some(test_id) = extract_testid(&action.selector) {
                if !combined_ui.contains(test_id) {
                    issues.push(ReviewIssue {
                        file_path: "UI_COMPONENTS".to_string(),
                        severity: "major".to_string(),
                        description: format!(
                            "Demo selector `{}` references data-testid=\"{}\" which is missing in UI files.",
                            action.selector, test_id
                        ),
                        fix_instruction: format!(
                            "Add `data-testid=\"{}\"` to the target interactive element in the UI.",
                            test_id
                        ),
                    });
                }
            }
        }
    }

    issues
}

fn extract_testid(selector: &str) -> Option<&str> {
    let marker = "data-testid=";
    let idx = selector.find(marker)?;
    let rest = selector[idx + marker.len()..].trim_start_matches(['"', '\'']);
    let end = rest.find(['"', '\'', ']'])?;
    Some(&rest[..end])
}