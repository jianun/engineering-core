//! Advisory routing only. Never sends source code or changes the active model.
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    models: BTreeMap<String, Model>,
    allowed_providers: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    provider: String,
    model: String,
    thinking: String,
    enabled: bool,
}
pub fn route(path: &Path, role: &str, risk: &str) -> Result<serde_json::Value> {
    let policy: Policy = serde_json::from_slice(&fs::read(path)?)?;
    let tier = match (role, risk) {
        ("analyze" | "implement" | "debug" | "review" | "test" | "docs", "high") => "deep",
        ("debug" | "review", "low" | "medium") => "deep",
        ("docs" | "test", "low") => "fast",
        ("analyze" | "implement" | "test" | "docs", "low" | "medium") => "balanced",
        _ => bail!("Unknown role or risk"),
    };
    let m = policy
        .models
        .get(tier)
        .context("Required model tier is missing")?;
    if !m.enabled
        || !policy.allowed_providers.contains(&m.provider)
        || m.model.trim().is_empty()
        || m.model.contains("REPLACE")
        || !["off", "minimal", "low", "medium", "high", "xhigh"].contains(&m.thinking.as_str())
    {
        bail!("Required model is not configured or allowed");
    }
    Ok(
        json!({"protocol_version":1,"role":role,"risk":risk,"tier":tier,"provider":m.provider,"model":m.model,"thinking":m.thinking,"advisory":true}),
    )
}
