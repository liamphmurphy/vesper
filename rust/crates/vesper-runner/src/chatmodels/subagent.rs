//! Which model and effort an in-turn subagent runs on, ported from
//! `server/internal/chatmodels/subagent.go`.
//!
//! By default a subagent keeps its parent's model and scales reasoning
//! effort (de-orchestrated on Antigravity), never guessing model codenames.
//! A workspace can instead configure a per-harness fast/standard/deep model
//! ladder. Either way a subagent never outranks its parent's tier or effort.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_harness::agentdef::{
    EFFORTS, EXPLORER_AGENT, HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX,
    OPTION_EXPLORER_MODEL, Resolved, SUBAGENT_TIER_DEEP, SUBAGENT_TIER_FAST,
    SUBAGENT_TIER_STANDARD, cut_effort_suffix,
};

use super::Model;
use super::auto::{offered_models, remember_offered};
use super::catalog::Catalog;
use super::subscription::eq_fold;

const TIER_SUB_FAST: u8 = 0;
const TIER_SUB_STANDARD: u8 = 1;
const TIER_SUB_DEEP: u8 = 2;

#[allow(clippy::expect_used)]
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static chatmodels regex")
}

static ORCHESTRATOR_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)orchestrator(?-u:\b)"));
static ORCHESTRATOR_LABEL_VARIANT_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?-u:\b)orchestrator[\t\n\f\r ]*\(([^)]+)\)"));

/// Go's `CutEffortSuffix`: the base slug and effort, or the model itself.
fn cut_effort(model: &str) -> (&str, &'static str) {
    cut_effort_suffix(model).unwrap_or((model, ""))
}

/// An optional model ID per subagent tier on one harness. Empty slots scale
/// effort on the parent model instead of switching models.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentTierModels {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fast: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub standard: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub deep: String,
}

impl SubagentTierModels {
    /// A copy with each slot trimmed.
    pub fn normalized(&self) -> SubagentTierModels {
        SubagentTierModels {
            fast: self.fast.trim().to_string(),
            standard: self.standard.trim().to_string(),
            deep: self.deep.trim().to_string(),
        }
    }

    /// Whether every slot is blank.
    pub fn is_zero(&self) -> bool {
        let n = self.normalized();
        n.fast.is_empty() && n.standard.is_empty() && n.deep.is_empty()
    }

    fn model_for_tier(&self, tier: u8) -> &str {
        match tier {
            TIER_SUB_FAST => &self.fast,
            TIER_SUB_DEEP => &self.deep,
            _ => &self.standard,
        }
    }
}

/// A workspace's per-harness subagent model ladders, keyed by harness name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SubagentTierRules(pub BTreeMap<String, SubagentTierModels>);

impl SubagentTierRules {
    /// The (trimmed) ladder for `harness`, or an empty one.
    pub fn for_harness(&self, harness: &str) -> SubagentTierModels {
        self.0
            .get(harness)
            .map(SubagentTierModels::normalized)
            .unwrap_or_default()
    }
}

/// A rejected tier rule (Go returns a plain error the caller wraps).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TierRulesError(pub String);

fn valid_subagent_harness(h: &str) -> bool {
    matches!(h, HARNESS_CLAUDE_CODE | HARNESS_CODEX | HARNESS_ANTIGRAVITY)
}

/// Parses stored JSONB rules leniently: empty, null or malformed input is no
/// rules, and unknown harnesses and all-empty ladders are dropped.
pub fn decode_subagent_tier_rules(raw: &[u8]) -> SubagentTierRules {
    let mut out = SubagentTierRules::default();
    if raw.is_empty() {
        return out;
    }
    let Ok(Some(parsed)) =
        serde_json::from_slice::<Option<BTreeMap<String, SubagentTierModels>>>(raw)
    else {
        return out;
    };
    for (harness, entry) in parsed {
        let h = harness.trim().to_lowercase();
        if !valid_subagent_harness(&h) {
            continue;
        }
        let n = entry.normalized();
        if !n.is_zero() {
            out.0.insert(h, n);
        }
    }
    out
}

/// Validates harness keys and model IDs, dropping all-empty ladders.
pub fn normalize_subagent_tier_rules(
    input: &SubagentTierRules,
) -> Result<SubagentTierRules, TierRulesError> {
    let mut out = SubagentTierRules::default();
    for (raw_harness, entry) in &input.0 {
        let h = raw_harness.trim().to_lowercase();
        if !valid_subagent_harness(&h) {
            return Err(TierRulesError(format!(
                "unknown harness {}",
                vesper_harness::gocompat::go_quote(raw_harness)
            )));
        }
        let n = entry.normalized();
        for (tier, val) in [
            ("fast", &n.fast),
            ("standard", &n.standard),
            ("deep", &n.deep),
        ] {
            if val.is_empty() {
                continue;
            }
            if val.len() > 128 {
                return Err(TierRulesError(format!(
                    "{h}.{tier} model id is too long (max 128 characters)"
                )));
            }
            if val.chars().any(|r| r < '\u{20}' || r == '\u{7f}') {
                return Err(TierRulesError(format!(
                    "{h}.{tier} model id contains invalid control characters"
                )));
            }
        }
        if !n.is_zero() {
            out.0.insert(h, n);
        }
    }
    Ok(out)
}

/// The harness target for an in-turn subagent job.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubagentModelResult {
    pub tier: String,
    pub model: String,
    pub effort: String,
}

impl Catalog {
    /// The live models one harness offers in `ws`: the in-process cache, else
    /// one non-waiting discovery. Never fails: an unavailable catalog is no
    /// models, so subagent calls still run.
    pub async fn models_for_harness(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
        harness: &str,
    ) -> Vec<Model> {
        if harness.is_empty() {
            return Vec::new();
        }
        let cached = offered_models(ws, harness);
        if !cached.is_empty() {
            return cached;
        }
        if db.is_none()
            && (self.require_key || (self.discover.is_none() && self.plan_models.is_none()))
        {
            return Vec::new();
        }
        match self.harness(db, ws, harness, false, false).await {
            Ok(h) if h.available && !h.models.is_empty() => {
                remember_offered(ws, std::slice::from_ref(&h));
                h.models
            }
            _ => Vec::new(),
        }
    }

    /// The tier, model and effort for a subagent on the parent run's harness.
    pub async fn resolve_subagent(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
        parent: &Resolved,
        agent_type: &str,
        requested_tier: &str,
        rules: &SubagentTierRules,
    ) -> SubagentModelResult {
        let models = self.models_for_harness(db, ws, &parent.harness).await;
        resolve_subagent_from_models(
            &parent.harness,
            &parent.model,
            parent.option("effort"),
            agent_type,
            requested_tier,
            parent.option(OPTION_EXPLORER_MODEL),
            &models,
            &rules.for_harness(&parent.harness),
        )
    }
}

/// Maps a parent's model and effort and a requested tier to the subagent's
/// target: effort-only scaling when `rule` is empty, else the rule's ladder,
/// checked against `models` when the catalog is known.
#[allow(clippy::too_many_arguments)]
pub fn resolve_subagent_from_models(
    _harness: &str,
    parent_model: &str,
    parent_effort: &str,
    agent_type: &str,
    requested_tier: &str,
    explorer_model_override: &str,
    models: &[Model],
    rule: &SubagentTierModels,
) -> SubagentModelResult {
    let req_tier = requested_tier.trim().to_lowercase();
    let effective_req = match req_tier.as_str() {
        "" if agent_type == EXPLORER_AGENT => SUBAGENT_TIER_FAST,
        "" => SUBAGENT_TIER_STANDARD,
        t => t,
    };
    let want_tier = parse_subagent_tier(effective_req);

    if agent_type == EXPLORER_AGENT
        && !explorer_model_override.is_empty()
        && (req_tier.is_empty() || req_tier == SUBAGENT_TIER_FAST)
    {
        return SubagentModelResult {
            tier: SUBAGENT_TIER_FAST.to_string(),
            model: explorer_model_override.to_string(),
            effort: String::new(),
        };
    }

    let rule = rule.normalized();
    let trimmed_parent = parent_model.trim();
    let (parent_base, suffix_effort) = cut_effort(trimmed_parent);
    let mut parent_effort = parent_effort.trim().to_lowercase();
    if parent_effort.is_empty() {
        parent_effort = suffix_effort.to_string();
    }

    let parent_entry = find_catalog_model(models, trimmed_parent, parent_base);
    let parent_for_class = parent_entry.clone().unwrap_or_else(|| Model {
        id: parent_base.to_string(),
        ..Model::default()
    });

    let mut effective_parent_model = parent_entry
        .as_ref()
        .map_or_else(|| trimmed_parent.to_string(), |e| e.id.clone());
    let mut effective_parent_entry = parent_entry;
    if is_orchestrator_model(&parent_for_class)
        && let Some(deorch) = deorchestrate_parent(models, &parent_for_class)
    {
        effective_parent_model = deorch.id.clone();
        effective_parent_entry = Some(deorch);
    }
    let effective_parent_base = cut_effort(&effective_parent_model).0.to_string();

    let mut eff_tier = want_tier.min(effort_cap_tier(&parent_effort));
    let mut chosen_model = effective_parent_model.clone();
    let mut chosen_entry = effective_parent_entry.clone();

    let resolve_configured = |target_id: &str| -> (String, Option<Model>) {
        if target_id.is_empty() {
            return (
                effective_parent_model.clone(),
                effective_parent_entry.clone(),
            );
        }
        let (target_base, _) = cut_effort(target_id);
        if !models.is_empty() {
            if let Some(entry) = find_catalog_model(models, target_id, target_base) {
                return (entry.id.clone(), Some(entry));
            }
            // A configured model the live catalog no longer lists: stay on the parent.
            return (
                effective_parent_model.clone(),
                effective_parent_entry.clone(),
            );
        }
        (target_id.to_string(), None)
    };

    if !rule.is_zero() {
        let refs = [
            effective_parent_model.as_str(),
            effective_parent_base.as_str(),
            trimmed_parent,
            parent_base,
        ];
        if let Some(matched) = match_rule_tier(&rule, &refs) {
            eff_tier = want_tier.min(matched);
            (chosen_model, chosen_entry) = resolve_configured(rule.model_for_tier(eff_tier));
        } else if !rule.fast.is_empty()
            && rule.standard.is_empty()
            && rule.deep.is_empty()
            && eff_tier == TIER_SUB_FAST
        {
            (chosen_model, chosen_entry) = resolve_configured(&rule.fast);
        }
        // Otherwise an unlisted parent on a multi-tier ladder stays on
        // itself with scaled effort.
    }

    let mut target_effort = target_subagent_effort(eff_tier);
    if !parent_effort.is_empty()
        && let Some(pr) = effort_rank(&parent_effort)
        && effort_rank(target_effort).is_none_or(|tr| tr > pr)
    {
        target_effort = &parent_effort;
    }

    let chosen_effort = match &chosen_entry {
        Some(entry) => clamp_model_effort(&entry.efforts, target_effort),
        None if !chosen_model.is_empty() && !parent_effort.is_empty() => target_effort.to_string(),
        None => String::new(),
    };

    SubagentModelResult {
        tier: subagent_tier_name(eff_tier).to_string(),
        model: chosen_model,
        effort: chosen_effort,
    }
}

/// The ladder tier one of `refs` names (deep first), case-insensitively,
/// with or without an effort suffix on the rule's model.
fn match_rule_tier(rule: &SubagentTierModels, refs: &[&str]) -> Option<u8> {
    [
        (TIER_SUB_DEEP, &rule.deep),
        (TIER_SUB_STANDARD, &rule.standard),
        (TIER_SUB_FAST, &rule.fast),
    ]
    .into_iter()
    .filter(|(_, model)| !model.is_empty())
    .find_map(|(tier, model)| {
        let (rule_base, _) = cut_effort(model);
        refs.iter()
            .filter(|r| !r.is_empty())
            .any(|r| eq_fold(r, model) || (!rule_base.is_empty() && eq_fold(r, rule_base)))
            .then_some(tier)
    })
}

fn find_catalog_model(models: &[Model], full_id: &str, base_id: &str) -> Option<Model> {
    if !full_id.is_empty()
        && let Some(m) = models.iter().find(|m| eq_fold(&m.id, full_id))
    {
        return Some(m.clone());
    }
    if !base_id.is_empty() && !eq_fold(base_id, full_id) {
        return models.iter().find(|m| eq_fold(&m.id, base_id)).cloned();
    }
    None
}

fn subagent_normalized_name(m: &Model) -> String {
    let (base, _) = cut_effort(m.id.trim());
    format!("{base} {}", m.label).trim().to_lowercase()
}

fn is_orchestrator_model(m: &Model) -> bool {
    ORCHESTRATOR_RE.is_match(&subagent_normalized_name(m))
}

/// The model an orchestrator conducts: "Orchestrator (Carbon)" or
/// `…-orchestrator-carbon` name "carbon".
fn orchestrator_variant(m: &Model) -> String {
    if let Some(c) = ORCHESTRATOR_LABEL_VARIANT_RE.captures(&m.label) {
        let v = c.get(1).map_or("", |g| g.as_str()).trim().to_lowercase();
        if !v.is_empty() {
            return v;
        }
    }
    let (base, _) = cut_effort(m.id.trim());
    let lower = base.to_lowercase();
    lower
        .split_once("-orchestrator-")
        .map(|(_, after)| after.trim().to_string())
        .unwrap_or_default()
}

/// The non-orchestrator model whose name carries the orchestrator's variant
/// as a whole word.
fn deorchestrate_parent(models: &[Model], parent: &Model) -> Option<Model> {
    let variant = orchestrator_variant(parent);
    if variant.is_empty() || models.is_empty() {
        return None;
    }
    let re = Regex::new(&format!(
        "(?:^|[^a-z0-9]){}(?:$|[^a-z0-9])",
        regex::escape(&variant)
    ))
    .ok()?;
    models
        .iter()
        .filter(|m| !is_orchestrator_model(m))
        .find(|m| re.is_match(&subagent_normalized_name(m)))
        .cloned()
}

fn parse_subagent_tier(tier: &str) -> u8 {
    match tier {
        SUBAGENT_TIER_FAST => TIER_SUB_FAST,
        SUBAGENT_TIER_DEEP => TIER_SUB_DEEP,
        _ => TIER_SUB_STANDARD,
    }
}

fn subagent_tier_name(tier: u8) -> &'static str {
    match tier {
        TIER_SUB_FAST => SUBAGENT_TIER_FAST,
        TIER_SUB_DEEP => SUBAGENT_TIER_DEEP,
        _ => SUBAGENT_TIER_STANDARD,
    }
}

/// The highest tier a parent at `effort` may hand down to.
fn effort_cap_tier(effort: &str) -> u8 {
    match effort {
        "low" => TIER_SUB_FAST,
        "medium" => TIER_SUB_STANDARD,
        _ => TIER_SUB_DEEP,
    }
}

fn target_subagent_effort(tier: u8) -> &'static str {
    match tier {
        TIER_SUB_FAST => "low",
        TIER_SUB_DEEP => "high",
        _ => "medium",
    }
}

fn effort_rank(e: &str) -> Option<usize> {
    EFFORTS.iter().position(|x| *x == e)
}

/// The model's highest effort at or below `target`, else its lowest.
fn clamp_model_effort(efforts: &[String], target: &str) -> String {
    let Some(target_idx) = effort_rank(target) else {
        return String::new();
    };
    let ranked = || efforts.iter().filter_map(|e| Some((effort_rank(e)?, e)));
    ranked()
        .filter(|(i, _)| *i <= target_idx)
        .max_by_key(|(i, _)| *i)
        .or_else(|| ranked().min_by_key(|(i, _)| *i))
        .map(|(_, e)| e.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use vesper_harness::agentdef::HELPER_AGENT;

    use super::*;

    fn m(id: &str, label: &str, default: bool, efforts: &[&str]) -> Model {
        Model {
            id: id.into(),
            label: label.into(),
            default,
            efforts: efforts.iter().map(|s| s.to_string()).collect(),
            default_effort: String::new(),
        }
    }

    fn res(tier: &str, model: &str, effort: &str) -> SubagentModelResult {
        SubagentModelResult {
            tier: tier.into(),
            model: model.into(),
            effort: effort.into(),
        }
    }

    fn ladder(deep: &str, standard: &str, fast: &str) -> SubagentTierModels {
        SubagentTierModels {
            fast: fast.into(),
            standard: standard.into(),
            deep: deep.into(),
        }
    }

    /// (name, harness, models, parent model, parent effort, agent type, tier, want)
    type EffortCase<'a> = (
        &'a str,
        &'a str,
        &'a Vec<Model>,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        SubagentModelResult,
    );
    /// (name, rule, parent model, parent effort, agent type, tier, want)
    type LadderCase<'a> = (
        &'a str,
        &'a SubagentTierModels,
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        SubagentModelResult,
    );

    const LMH: &[&str] = &["low", "medium", "high"];
    const LMHX: &[&str] = &["low", "medium", "high", "xhigh"];

    #[test]
    fn effort_only_default() {
        let claude = vec![
            m("default", "Default (recommended)", true, &EFFORTS),
            m("opus", "Opus 5.5", false, &EFFORTS),
            m("fable", "Fable 5.2", false, &EFFORTS),
            m("sonnet", "Sonnet 5.5", false, &EFFORTS),
            m("haiku", "Haiku 5.5", false, &[]),
        ];
        let codex = vec![
            m("gpt-6-codex", "GPT-6 Codex", true, LMHX),
            m(
                "gpt-6-codex-mini",
                "GPT-6 Codex Mini",
                false,
                &["medium", "high"],
            ),
        ];
        let agy = vec![
            m("gemini-4-carbon", "Gemini 4 Carbon", false, LMH),
            m("gemini-4-neon", "Gemini 4 Neon", false, LMHX),
            m("gemini-4-hydrogen", "Gemini 4 Hydrogen", false, LMH),
            m("gemini-5-xenon", "Gemini 5 Xenon", false, LMH),
            m(
                "gemini-pro-orchestrator",
                "Orchestrator (Carbon)",
                false,
                &[],
            ),
            m(
                "gemini-pro-orchestrator-neon",
                "Orchestrator (Neon)",
                false,
                &[],
            ),
            m(
                "gemini-pro-orchestrator-xenon",
                "Orchestrator (Xenon)",
                false,
                &[],
            ),
        ];
        let (cc, cx, ag) = (HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_ANTIGRAVITY);
        let cases: Vec<EffortCase> = vec![
            (
                "claude fable fast",
                cc,
                &claude,
                "fable",
                "xhigh",
                HELPER_AGENT,
                "fast",
                res("fast", "fable", "low"),
            ),
            (
                "claude fable standard",
                cc,
                &claude,
                "fable",
                "xhigh",
                HELPER_AGENT,
                "",
                res("standard", "fable", "medium"),
            ),
            (
                "claude fable deep",
                cc,
                &claude,
                "fable",
                "xhigh",
                HELPER_AGENT,
                "deep",
                res("deep", "fable", "high"),
            ),
            (
                "claude explorer",
                cc,
                &claude,
                "sonnet",
                "high",
                EXPLORER_AGENT,
                "",
                res("fast", "sonnet", "low"),
            ),
            (
                "claude medium caps deep",
                cc,
                &claude,
                "sonnet",
                "medium",
                HELPER_AGENT,
                "deep",
                res("standard", "sonnet", "medium"),
            ),
            (
                "claude low caps deep",
                cc,
                &claude,
                "sonnet",
                "low",
                HELPER_AGENT,
                "deep",
                res("fast", "sonnet", "low"),
            ),
            (
                "claude effort-less",
                cc,
                &claude,
                "haiku",
                "",
                HELPER_AGENT,
                "fast",
                res("fast", "haiku", ""),
            ),
            (
                "codex scales effort",
                cx,
                &codex,
                "gpt-6-codex",
                "xhigh",
                HELPER_AGENT,
                "fast",
                res("fast", "gpt-6-codex", "low"),
            ),
            (
                "codex mini clamps",
                cx,
                &codex,
                "gpt-6-codex-mini",
                "high",
                HELPER_AGENT,
                "fast",
                res("fast", "gpt-6-codex-mini", "medium"),
            ),
            (
                "agy neon",
                ag,
                &agy,
                "gemini-4-neon",
                "xhigh",
                HELPER_AGENT,
                "fast",
                res("fast", "gemini-4-neon", "low"),
            ),
            (
                "agy orchestrator carbon",
                ag,
                &agy,
                "gemini-pro-orchestrator",
                "",
                HELPER_AGENT,
                "standard",
                res("standard", "gemini-4-carbon", "medium"),
            ),
            (
                "agy orchestrator neon",
                ag,
                &agy,
                "gemini-pro-orchestrator-neon",
                "",
                HELPER_AGENT,
                "deep",
                res("deep", "gemini-4-neon", "high"),
            ),
            (
                "agy orchestrator xenon",
                ag,
                &agy,
                "gemini-pro-orchestrator-xenon",
                "",
                EXPLORER_AGENT,
                "",
                res("fast", "gemini-5-xenon", "low"),
            ),
        ];
        for (name, h, models, pm, pe, at, rt, want) in cases {
            let got = resolve_subagent_from_models(
                h,
                pm,
                pe,
                at,
                rt,
                "",
                models,
                &SubagentTierModels::default(),
            );
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn custom_ladders_and_fallbacks() {
        let agy = vec![
            m("gemini-4-carbon", "Gemini 4 Carbon", false, LMH),
            m("gemini-4-neon", "Gemini 4 Neon", false, LMHX),
            m("gemini-4-hydrogen", "Gemini 4 Hydrogen", false, LMH),
            m("gemini-5-krypton", "Gemini 5 Krypton", false, LMH),
            m(
                "gemini-pro-orchestrator",
                "Orchestrator (Carbon)",
                false,
                &[],
            ),
            m(
                "gemini-pro-orchestrator-neon",
                "Orchestrator (Neon)",
                false,
                &[],
            ),
            m("claude-opus-5-5", "Claude Opus 5.5", false, LMH),
        ];
        let gl = ladder("gemini-4-carbon", "gemini-4-neon", "gemini-4-hydrogen");
        let stale = ladder("gemini-4-carbon", "gemini-4-neon", "gemini-3.8-flash");
        let fast_only = ladder("", "", "gemini-4-hydrogen");
        let (h, e) = (HELPER_AGENT, EXPLORER_AGENT);
        let cases: Vec<LadderCase> = vec![
            (
                "carbon explorer",
                &gl,
                "gemini-4-carbon",
                "high",
                e,
                "",
                res("fast", "gemini-4-hydrogen", "low"),
            ),
            (
                "carbon helper default",
                &gl,
                "gemini-4-carbon",
                "high",
                h,
                "",
                res("standard", "gemini-4-neon", "medium"),
            ),
            (
                "carbon helper deep",
                &gl,
                "gemini-4-carbon",
                "high",
                h,
                "deep",
                res("deep", "gemini-4-carbon", "high"),
            ),
            (
                "orchestrator carbon",
                &gl,
                "gemini-pro-orchestrator",
                "",
                h,
                "standard",
                res("standard", "gemini-4-neon", "medium"),
            ),
            (
                "carbon effort suffix",
                &gl,
                "gemini-4-carbon-high",
                "",
                h,
                "fast",
                res("fast", "gemini-4-hydrogen", "low"),
            ),
            (
                "neon fast",
                &gl,
                "gemini-4-neon",
                "xhigh",
                h,
                "fast",
                res("fast", "gemini-4-hydrogen", "low"),
            ),
            (
                "neon standard",
                &gl,
                "gemini-4-neon",
                "xhigh",
                h,
                "standard",
                res("standard", "gemini-4-neon", "medium"),
            ),
            (
                "neon deep capped",
                &gl,
                "gemini-4-neon",
                "xhigh",
                h,
                "deep",
                res("standard", "gemini-4-neon", "medium"),
            ),
            (
                "orchestrator neon deep capped",
                &gl,
                "gemini-pro-orchestrator-neon",
                "",
                h,
                "deep",
                res("standard", "gemini-4-neon", "medium"),
            ),
            (
                "hydrogen deep capped",
                &gl,
                "gemini-4-hydrogen",
                "high",
                h,
                "deep",
                res("fast", "gemini-4-hydrogen", "low"),
            ),
            (
                "unlisted claude-opus",
                &gl,
                "claude-opus-5-5",
                "high",
                h,
                "fast",
                res("fast", "claude-opus-5-5", "low"),
            ),
            (
                "unlisted krypton",
                &gl,
                "gemini-5-krypton",
                "high",
                h,
                "standard",
                res("standard", "gemini-5-krypton", "medium"),
            ),
            (
                "stale fast model",
                &stale,
                "gemini-4-carbon",
                "high",
                h,
                "fast",
                res("fast", "gemini-4-carbon", "low"),
            ),
            (
                "fast-only across parents",
                &fast_only,
                "claude-opus-5-5",
                "high",
                e,
                "",
                res("fast", "gemini-4-hydrogen", "low"),
            ),
            (
                "fast-only keeps standard",
                &fast_only,
                "claude-opus-5-5",
                "high",
                h,
                "standard",
                res("standard", "claude-opus-5-5", "medium"),
            ),
            (
                "low effort parent caps",
                &gl,
                "gemini-4-carbon",
                "low",
                h,
                "deep",
                res("deep", "gemini-4-carbon", "low"),
            ),
        ];
        for (name, rule, pm, pe, at, rt, want) in cases {
            let got =
                resolve_subagent_from_models(HARNESS_ANTIGRAVITY, pm, pe, at, rt, "", &agy, rule);
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn overrides_and_cold_fallback() {
        let agy = vec![
            m("gemini-4-carbon", "Gemini 4 Carbon", false, LMH),
            m("gemini-4-neon", "Gemini 4 Neon", false, LMH),
            m("gemini-4-hydrogen", "Gemini 4 Hydrogen", false, LMH),
        ];
        let l = ladder("gemini-4-carbon", "gemini-4-neon", "gemini-4-hydrogen");
        let ag = HARNESS_ANTIGRAVITY;
        let e = EXPLORER_AGENT;
        let none = SubagentTierModels::default();
        let r = resolve_subagent_from_models;
        assert_eq!(
            r(
                ag,
                "gemini-4-carbon",
                "high",
                e,
                "",
                "custom-fast",
                &agy,
                &l
            ),
            res("fast", "custom-fast", "")
        );
        assert_eq!(
            r(
                ag,
                "gemini-4-carbon",
                "high",
                e,
                "fast",
                "custom-fast",
                &agy,
                &l
            ),
            res("fast", "custom-fast", "")
        );
        assert_eq!(
            r(
                ag,
                "gemini-4-carbon",
                "high",
                e,
                "standard",
                "custom-fast",
                &agy,
                &l
            ),
            res("standard", "gemini-4-neon", "medium")
        );
        assert_eq!(
            r(ag, "gemini-4-neon", "high", e, "", "", &[], &none),
            res("fast", "gemini-4-neon", "low")
        );
        assert_eq!(
            r(ag, "gemini-4-carbon", "high", e, "", "", &[], &l),
            res("fast", "gemini-4-hydrogen", "low")
        );
        assert_eq!(
            r(HARNESS_CODEX, "gpt-6-codex", "", e, "", "", &[], &none),
            res("fast", "gpt-6-codex", "")
        );
    }

    #[test]
    fn normalize_and_decode_tier_rules() {
        let mut input = BTreeMap::new();
        input.insert(
            "antigravity".to_string(),
            ladder(" gemini-4-carbon ", "gemini-4-neon", "gemini-4-hydrogen"),
        );
        input.insert("codex".to_string(), SubagentTierModels::default());
        let norm = normalize_subagent_tier_rules(&SubagentTierRules(input)).unwrap();
        assert_eq!(norm.0.len(), 1);
        assert_eq!(
            norm.0[HARNESS_ANTIGRAVITY],
            ladder("gemini-4-carbon", "gemini-4-neon", "gemini-4-hydrogen")
        );

        let one = |h: &str, fast: &str| {
            SubagentTierRules(BTreeMap::from([(h.to_string(), ladder("", "", fast))]))
        };
        assert_eq!(
            normalize_subagent_tier_rules(&one("unknown", "m"))
                .unwrap_err()
                .to_string(),
            r#"unknown harness "unknown""#
        );
        assert_eq!(
            normalize_subagent_tier_rules(&one(HARNESS_CLAUDE_CODE, "bad\nmodel"))
                .unwrap_err()
                .to_string(),
            "claude-code.fast model id contains invalid control characters"
        );
        assert!(normalize_subagent_tier_rules(&one(HARNESS_CODEX, &"x".repeat(129))).is_err());

        let decoded = decode_subagent_tier_rules(
            br#"{"antigravity":{"deep":"gemini-4-carbon","standard":"gemini-4-neon","fast":"gemini-4-hydrogen"},"ignored":{"fast":"x"},"codex":{}}"#,
        );
        assert_eq!(decoded.0.len(), 1);
        assert_eq!(
            decoded.for_harness(HARNESS_ANTIGRAVITY).deep,
            "gemini-4-carbon"
        );
        assert!(decode_subagent_tier_rules(b"").0.is_empty());
        assert!(decode_subagent_tier_rules(b"null").0.is_empty());
        assert!(decode_subagent_tier_rules(b"{bad").0.is_empty());
    }
}
