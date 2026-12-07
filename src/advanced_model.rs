//! Deterministic advanced routing. Inventory is supplied by the adapter, not fetched here.
use anyhow::{bail, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fs, path::Path};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    allowed_providers: Vec<String>,
    models: Vec<Model>,
    rules: Vec<Rule>,
    default_tier: String,
    max_failures: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    provider: String,
    model: String,
    tier: String,
    thinking: String,
    enabled: bool,
    context_tokens: u64,
    tools: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    name: String,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    risks: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    tier: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    role: String,
    risk: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    estimated_context_tokens: u64,
    #[serde(default)]
    requires_tools: bool,
    #[serde(default)]
    failures: u32,
    #[serde(default)]
    previous_tier: Option<String>,
    inventory: Option<Vec<Available>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Available {
    provider: String,
    model: String,
}
fn rank(s: &str) -> Result<usize> {
    match s {
        "fast" => Ok(0),
        "balanced" => Ok(1),
        "deep" => Ok(2),
        _ => bail!("Invalid tier: {s}"),
    }
}
fn valid_role(s: &str) -> bool {
    ["analyze", "implement", "debug", "review", "test", "docs"].contains(&s)
}
fn valid_risk(s: &str) -> bool {
    ["low", "medium", "high"].contains(&s)
}
fn decide(p: Policy, t: Task) -> Result<Value> {
    if !valid_role(&t.role) || !valid_risk(&t.risk) || p.max_failures == 0 {
        bail!("Invalid task or retry limit")
    }
    let mut tier = rank(&p.default_tier)?;
    for r in &p.rules {
        rank(&r.tier)?;
        if r.name.trim().is_empty()
            || r.roles.iter().any(|s| !valid_role(s))
            || r.risks.iter().any(|s| !valid_risk(s))
        {
            bail!("Invalid rule")
        }
    }
    for m in &p.models {
        rank(&m.tier)?;
        if m.enabled
            && (m.model.trim().is_empty()
                || m.model.contains("REPLACE")
                || m.context_tokens == 0
                || !["off", "minimal", "low", "medium", "high", "xhigh"]
                    .contains(&m.thinking.as_str()))
        {
            bail!("Invalid enabled model")
        }
    }
    let mut reasons = Vec::new();
    for r in &p.rules {
        if (r.roles.is_empty() || r.roles.contains(&t.role))
            && (r.risks.is_empty() || r.risks.contains(&t.risk))
            && (r.tags.is_empty() || r.tags.iter().any(|x| t.tags.contains(x)))
        {
            tier = rank(&r.tier)?;
            reasons.push(r.name.clone());
            break;
        }
    }
    if t.risk == "high" || t.role == "debug" || t.role == "review" {
        tier = 2;
        reasons.push("mandatory deep floor".into());
    }
    if let Some(prev) = &t.previous_tier {
        tier = tier.max(rank(prev)?);
    }
    if t.failures >= p.max_failures {
        bail!("Retry limit reached; human review required")
    }
    if t.failures > 0 {
        if t.previous_tier.is_none() {
            bail!("previous_tier required after failure")
        }
        tier = (tier + 1).min(2);
        reasons.push("failure escalation".into());
    }
    let inventory_verified = t.inventory.is_some();
    for level in tier..=2 {
        for m in &p.models {
            if rank(&m.tier)? != level
                || !m.enabled
                || !p.allowed_providers.contains(&m.provider)
                || m.context_tokens < t.estimated_context_tokens
                || (t.requires_tools && !m.tools)
            {
                continue;
            }
            if let Some(inv) = &t.inventory {
                if !inv
                    .iter()
                    .any(|a| a.provider == m.provider && a.model == m.model)
                {
                    continue;
                }
            }
            return Ok(
                json!({"protocol_version":2,"role":t.role,"risk":t.risk,"tier":m.tier,"provider":m.provider,"model":m.model,"thinking":m.thinking,"reasons":reasons,"inventory_verified":inventory_verified,"advisory":true}),
            );
        }
    }
    bail!("No eligible model at required tier or higher")
}
pub fn route(policy: &Path, descriptor: &str) -> Result<Value> {
    decide(
        serde_json::from_slice(&fs::read(policy)?)?,
        serde_json::from_str(descriptor)?,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    fn policy() -> Policy {
        serde_json::from_value(json!({"allowed_providers":["p"],"default_tier":"fast","max_failures":3,"rules":[],"models":[{"provider":"p","model":"f","tier":"fast","thinking":"low","enabled":true,"context_tokens":100,"tools":false},{"provider":"p","model":"d","tier":"deep","thinking":"high","enabled":true,"context_tokens":1000,"tools":true}]})).unwrap()
    }
    fn task(risk: &str) -> Task {
        serde_json::from_value(json!({"role":"docs","risk":risk})).unwrap()
    }
    #[test]
    fn high_floor() {
        assert_eq!(decide(policy(), task("high")).unwrap()["model"], "d");
    }
    #[test]
    fn capability() {
        let mut t = task("low");
        t.requires_tools = true;
        assert_eq!(decide(policy(), t).unwrap()["model"], "d");
    }
    #[test]
    fn no_downgrade() {
        let mut t = task("high");
        t.inventory = Some(vec![Available {
            provider: "p".into(),
            model: "f".into(),
        }]);
        assert!(decide(policy(), t).is_err());
    }
    #[test]
    fn escalation() {
        let mut t = task("low");
        t.failures = 1;
        t.previous_tier = Some("fast".into());
        assert_eq!(decide(policy(), t).unwrap()["model"], "d");
    }
    #[test]
    fn retry_limit() {
        let mut t = task("low");
        t.failures = 3;
        assert!(decide(policy(), t).is_err());
    }
}
