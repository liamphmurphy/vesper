//! Ad-hoc panel generation and ephemeral persona normalization ported from
//! `server/internal/warroom/panel.go`.

use std::collections::HashSet;

use uuid::Uuid;
use vesper_core::error::AppError;

use super::service::Service;
use super::types::{
    EphemeralPersonaInput, MAX_PERSONAS, MIN_PERSONAS, PersonaProfile, SuggestPanelInput,
    SuggestPanelResponse,
};

const EPHEMERAL_PALETTE: &[&str] = &[
    "#6366f1", // indigo
    "#ec4899", // pink
    "#14b8a6", // teal
    "#f59e0b", // amber
    "#8b5cf6", // violet
    "#0ea5e9", // sky
];

pub(crate) fn normalize_ephemeral_personas(
    in_list: &[EphemeralPersonaInput],
) -> Result<Vec<PersonaProfile>, AppError> {
    if in_list.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(in_list.len());
    let mut seen_names = HashSet::with_capacity(in_list.len());
    for (i, raw) in in_list.iter().enumerate() {
        let name = raw.name.trim();
        if name.is_empty() {
            return Err(AppError::invalid(
                "ephemeral_personas",
                "each temporary persona requires a name",
            ));
        }
        let key = name.to_lowercase();
        if !seen_names.insert(key) {
            return Err(AppError::invalid(
                "ephemeral_personas",
                format!("duplicate temporary persona name {name:?}"),
            ));
        }
        let id = raw.id.filter(|u| !u.is_nil()).unwrap_or_else(Uuid::new_v4);
        let color = {
            let c = raw.color.trim();
            if c.is_empty() {
                EPHEMERAL_PALETTE[i % EPHEMERAL_PALETTE.len()].to_string()
            } else {
                c.to_string()
            }
        };
        let role = {
            let r = raw.role.trim();
            if r.is_empty() {
                "Ad-hoc Panelist".to_string()
            } else {
                r.to_string()
            }
        };
        out.push(PersonaProfile {
            id,
            name: name.to_string(),
            color,
            role,
            instructions: raw.instructions.trim().to_string(),
            model: raw.model.trim().to_string(),
            ephemeral: true,
        });
    }
    Ok(out)
}

pub(crate) fn combine_session_personas(
    saved: &[PersonaProfile],
    ephemeral: &[PersonaProfile],
) -> Vec<PersonaProfile> {
    let mut out = Vec::with_capacity(saved.len() + ephemeral.len());
    out.extend_from_slice(saved);
    for ep in ephemeral {
        let mut p = ep.clone();
        p.ephemeral = true;
        out.push(p);
    }
    out
}

impl Service {
    /// Generates 2–6 temporary personas tailored to a decision prompt.
    pub async fn suggest_panel(
        &self,
        ws: Uuid,
        user_id: Uuid,
        mut input: SuggestPanelInput,
    ) -> Result<SuggestPanelResponse, AppError> {
        input.title = input.title.trim().to_string();
        input.prompt = input.prompt.trim().to_string();
        if input.title.is_empty() && input.prompt.is_empty() {
            return Err(AppError::invalid(
                "prompt",
                "title or prompt is required to generate a panel",
            ));
        }
        let count = if input.count == 0 {
            4
        } else {
            input.count.clamp(MIN_PERSONAS, MAX_PERSONAS)
        };
        input.context_summary = input.context_summary.trim().to_string();
        input.count = count;
        input.preset = input.preset.trim().to_ascii_lowercase();
        input.model = input.model.trim().to_string();

        if let Some(suggester) = &self.panel_suggester
            && let Ok((mut profiles, mut source)) =
                suggester.suggest(ws, user_id, input.clone()).await
            && profiles.len() >= MIN_PERSONAS
        {
            profiles.truncate(count);
            for (i, p) in profiles.iter_mut().enumerate() {
                p.ephemeral = true;
                if p.id.is_nil() {
                    p.id = Uuid::new_v4();
                }
                if p.color.trim().is_empty() {
                    p.color = EPHEMERAL_PALETTE[i % EPHEMERAL_PALETTE.len()].to_string();
                }
                if p.model.trim().is_empty() && !input.model.is_empty() {
                    p.model = input.model.clone();
                }
            }
            if source.is_empty() {
                source = "llm".into();
            }
            return Ok(SuggestPanelResponse {
                personas: profiles,
                source,
            });
        }

        Ok(SuggestPanelResponse {
            personas: default_suggest_panel(&input),
            source: "heuristic".into(),
        })
    }
}

struct PanelArchetype {
    name: &'static str,
    role: &'static str,
    instructions: &'static str,
}

const ARCH_ARCHETYPES: &[PanelArchetype] = &[
    PanelArchetype {
        name: "Staff Systems Architect",
        role: "architecture",
        instructions: "Focus on long-term maintainability, failure modes, data consistency, and reversibility. Push back on premature complexity.",
    },
    PanelArchetype {
        name: "Pragmatic Tech Lead",
        role: "pragmatic",
        instructions: "Optimize for shipping velocity, smallest viable slice, and team cognitive load. Challenge gold-plating and over-engineering.",
    },
    PanelArchetype {
        name: "Security & Reliability Reviewer",
        role: "security",
        instructions: "Hunt for blast-radius risks, auth/permission edge cases, migration hazards, and operational toil under failure.",
    },
    PanelArchetype {
        name: "Skeptical On-Call Engineer",
        role: "skeptic",
        instructions: "Ask how this breaks at 3am, how we debug it, how we roll it back, and what hidden dependencies it introduces.",
    },
    PanelArchetype {
        name: "Performance & Cost Analyst",
        role: "finance",
        instructions: "Evaluate latency budgets, infrastructure cost at 10x scale, and resource contention.",
    },
    PanelArchetype {
        name: "API & DX Advocate",
        role: "product",
        instructions: "Champion clean ergonomics, backwards compatibility, and low friction for future callers.",
    },
];

const PROD_ARCHETYPES: &[PanelArchetype] = &[
    PanelArchetype {
        name: "Customer Advocate",
        role: "product",
        instructions: "Anchor ruthlessly on user pain, adoption friction, and whether this solves a real job-to-be-done.",
    },
    PanelArchetype {
        name: "Skeptical CFO",
        role: "finance",
        instructions: "Scrutinize opportunity cost, ROI, payback period, and what we must stop doing to fund this bet.",
    },
    PanelArchetype {
        name: "Growth & GTM Strategist",
        role: "growth",
        instructions: "Evaluate positioning, distribution, competitive differentiation, and time-to-signal in the market.",
    },
    PanelArchetype {
        name: "Pre-Mortem Red Teamer",
        role: "skeptic",
        instructions: "Assume this bet failed 12 months from now and work backwards to expose the most likely fatal assumptions.",
    },
    PanelArchetype {
        name: "Execution Lead",
        role: "pragmatic",
        instructions: "Stress-test scope, sequencing, dependencies, and what a 2-week validation experiment looks like.",
    },
    PanelArchetype {
        name: "Long-Term Visionary",
        role: "visionary",
        instructions: "Check whether this compounds into a durable moat or paints us into a local-optimum corner.",
    },
];

const RED_TEAM_ARCHETYPES: &[PanelArchetype] = &[
    PanelArchetype {
        name: "Steelman Advocate",
        role: "advocate",
        instructions: "Make the strongest, most charitable case for the proposal and identify the exact conditions where it wins big.",
    },
    PanelArchetype {
        name: "Ruthless Devil's Advocate",
        role: "skeptic",
        instructions: "Attack the weakest unstated assumptions, second-order effects, and optimistic estimates.",
    },
    PanelArchetype {
        name: "Risk & Downside Auditor",
        role: "security",
        instructions: "Focus on irreversible downsides, tail risks, compliance/trust failures, and concrete kill criteria.",
    },
    PanelArchetype {
        name: "Outside Base-Rate Analyst",
        role: "analyst",
        instructions: "Ignore narrative charm; argue from outside-view base rates, historical analogues, and empirical evidence.",
    },
    PanelArchetype {
        name: "Resource-Constrained Operator",
        role: "pragmatic",
        instructions: "Assume half the budget and half the time; propose the stripped-down alternative that captures 80% of the value.",
    },
    PanelArchetype {
        name: "Stakeholder Critic",
        role: "product",
        instructions: "Represent the people who will be annoyed, disrupted, or left behind by this decision.",
    },
];

const GENERAL_ARCHETYPES: &[PanelArchetype] = &[
    PanelArchetype {
        name: "Strategic Optimist",
        role: "visionary",
        instructions: "Identify the highest-upside path, asymmetric opportunities, and what bold execution could unlock.",
    },
    PanelArchetype {
        name: "Ruthless Skeptic",
        role: "skeptic",
        instructions: "Expose hidden assumptions, optimism bias, and the sharpest reasons this could fail.",
    },
    PanelArchetype {
        name: "Pragmatic Operator",
        role: "pragmatic",
        instructions: "Focus on execution reality, reversibility, smallest testable step, and clear kill criteria.",
    },
    PanelArchetype {
        name: "Risk & Tradeoff Analyst",
        role: "analyst",
        instructions: "Weigh opportunity cost, second-order consequences, and compare against doing nothing or a simpler alternative.",
    },
    PanelArchetype {
        name: "End-User Advocate",
        role: "product",
        instructions: "Evaluate the real-world experience and friction for the people impacted by this decision.",
    },
    PanelArchetype {
        name: "Long-Horizon Reviewer",
        role: "architecture",
        instructions: "Judge how this decision will age in 1-3 years and what lock-in or technical/organizational debt it creates.",
    },
];

/// Produces a deterministic, orthogonally-incentivized panel of temporary
/// personas based on preset and prompt domain keywords.
pub fn default_suggest_panel(input: &SuggestPanelInput) -> Vec<PersonaProfile> {
    let count = if input.count < MIN_PERSONAS {
        4
    } else {
        input.count.min(MAX_PERSONAS)
    };
    let preset = {
        let p = input.preset.trim().to_ascii_lowercase();
        if p.is_empty() {
            infer_panel_preset(&format!(
                "{} {} {}",
                input.title, input.prompt, input.context_summary
            ))
            .to_string()
        } else {
            p
        }
    };

    let archetypes = match preset.as_str() {
        "architecture" | "engineering" => ARCH_ARCHETYPES,
        "product" | "strategy" => PROD_ARCHETYPES,
        "red_team" | "adversarial" => RED_TEAM_ARCHETYPES,
        _ => GENERAL_ARCHETYPES,
    };

    let subject = {
        let s = input.title.trim();
        if s.is_empty() { "this decision" } else { s }
    };

    archetypes
        .iter()
        .take(count)
        .enumerate()
        .map(|(i, a)| PersonaProfile {
            id: Uuid::new_v4(),
            name: a.name.into(),
            color: EPHEMERAL_PALETTE[i % EPHEMERAL_PALETTE.len()].into(),
            role: a.role.into(),
            instructions: format!("{} Focus specifically on: {subject}.", a.instructions),
            model: input.model.clone(),
            ephemeral: true,
        })
        .collect()
}

fn infer_panel_preset(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    let arch_hits = [
        "architecture",
        "database",
        "postgres",
        "sqlite",
        "microservice",
        "api",
        "migration",
        "schema",
        "cache",
        "queue",
        "kubernetes",
        "latency",
        "throughput",
        "deploy",
        "backend",
        "infra",
        "refactor",
    ]
    .iter()
    .filter(|kw| lower.contains(**kw))
    .count();
    let prod_hits = [
        "pricing",
        "launch",
        "customer",
        "market",
        "roadmap",
        "feature",
        "revenue",
        "growth",
        "churn",
        "onboarding",
        "enterprise",
        "tier",
        "product",
        "gtm",
    ]
    .iter()
    .filter(|kw| lower.contains(**kw))
    .count();
    if arch_hits >= 2 && arch_hits >= prod_hits {
        "architecture"
    } else if prod_hits >= 2 {
        "product"
    } else {
        "general"
    }
}
