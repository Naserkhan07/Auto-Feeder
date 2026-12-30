use crate::core::llm_gateway::BridgeId;
use serde::Deserialize;
use std::fs;

#[derive(Clone, Debug, Deserialize)]
pub struct RoleSpec {
    pub name: String,
    pub primary_bridge: BridgeId,
    pub fallback_bridge: BridgeId,
    pub temperature: f32,
    pub prompt_file: String,
}

pub struct LoadedRole {
    pub spec: RoleSpec,
    pub system_prompt: String,
}

pub fn load_role(toml_file: &str, embedded_toml: &str, embedded_prompt: &str) -> LoadedRole {
    let raw_toml = fs::read_to_string(format!("roles/{toml_file}"))
        .unwrap_or_else(|_| embedded_toml.to_string());

    let spec: RoleSpec = toml::from_str(&raw_toml)
        .unwrap_or_else(|e| panic!("Invalid role TOML '{toml_file}': {e}"));

    let system_prompt = fs::read_to_string(format!("prompts/{}", spec.prompt_file))
        .unwrap_or_else(|_| embedded_prompt.to_string());

    LoadedRole {
        spec,
        system_prompt,
    }
}