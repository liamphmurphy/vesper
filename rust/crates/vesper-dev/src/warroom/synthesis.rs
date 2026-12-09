//! Deterministic offline analytical runner, Phase 3 synthesis builder, and
//! small utility helpers ported from `server/internal/warroom/synthesis.go`.

use std::collections::HashSet;

use uuid::Uuid;

use super::types::{
    DissentItem, Entry, PHASE_BLIND, PHASE_RED_TEAM, PersonaProfile, PersonaPromptRequest,
    PersonaPromptResponse, Session, Synthesis, TradeoffRow,
};

struct PersonaLens {
    name: &'static str,
    stance_prefix: &'static str,
    base_conf: i32,
    assumption: &'static str,
    second_assump: &'static str,
    primary_risk: &'static str,
    secondary_risk: &'static str,
    critique_angle: &'static str,
}

const ANALYTICAL_LENSES: &[PersonaLens] = &[
    PersonaLens {
        name: "Systems & Architecture",
        stance_prefix: "Stage an incremental architectural migration with clear rollback seams",
        base_conf: 74,
        assumption: "Core interfaces can be isolated behind a versioned adapter before full cutover.",
        second_assump: "Operational telemetry is sufficient to detect regressions within 24 hours.",
        primary_risk: "Hidden coupling across data stores could turn a partial rollout into a dual-write outage.",
        secondary_risk: "Long-lived migration shims add permanent maintenance drag if sunset criteria are vague.",
        critique_angle: "underestimates integration blast radius and rollback latency",
    },
    PersonaLens {
        name: "Risk & Adversarial Security",
        stance_prefix: "Delay irreversible commitment until failure modes and blast radius are bounded",
        base_conf: 62,
        assumption: "Worst-case failure cost outweighs a 2–4 week delay in shipping the full change.",
        second_assump: "A small canary cohort will surface edge-case failure modes before general release.",
        primary_risk: "Optimistic tail-risk estimates mask correlated failures under peak load.",
        secondary_risk: "Bypassing guardrails for speed creates compliance and trust debt that compounds.",
        critique_angle: "treats tail risks as independent and lacks explicit abort thresholds",
    },
    PersonaLens {
        name: "Product Velocity & Customer Impact",
        stance_prefix: "Ship the narrowest reversible slice now to capture real user signal",
        base_conf: 79,
        assumption: "User behavior will invalidate at least one upfront assumption within two weeks.",
        second_assump: "Time-to-learning is the binding constraint rather than upfront polish.",
        primary_risk: "Over-engineering before validation burns runway on the wrong problem.",
        secondary_risk: "Delaying feedback lets competitors or internal workarounds entrench.",
        critique_angle: "over-indexes on theoretical perfection at the expense of empirical learning speed",
    },
    PersonaLens {
        name: "Economics & Capital Efficiency",
        stance_prefix: "Cap upfront spend and tie phase-2 investment to measurable unit-economics gates",
        base_conf: 69,
        assumption: "Expected value is positive only if ongoing maintenance cost stays below 15% of team capacity.",
        second_assump: "Opportunity cost of displacing roadmap work is accurately priced.",
        primary_risk: "Sunk-cost momentum will keep funding the initiative even after ROI turns negative.",
        secondary_risk: "Unmeasured operational overhead erodes margin faster than headline gains.",
        critique_angle: "ignores opportunity cost and lacks a hard budget stop-loss",
    },
];

fn fnv1a_32(data: &[u8]) -> u32 {
    let mut hash: u32 = 2166136261;
    for &b in data {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16777619);
    }
    hash
}

fn contains_any(s: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| s.contains(n))
}

fn select_lens(p: &PersonaProfile) -> &'static PersonaLens {
    let combined = format!("{} {} {}", p.name, p.role, p.instructions).to_lowercase();
    if contains_any(
        &combined,
        &[
            "security",
            "risk",
            "skeptic",
            "audit",
            "red",
            "legal",
            "compliance",
            "cautious",
        ],
    ) {
        &ANALYTICAL_LENSES[1]
    } else if contains_any(
        &combined,
        &[
            "product", "growth", "customer", "ux", "design", "speed", "founder", "pm",
        ],
    ) {
        &ANALYTICAL_LENSES[2]
    } else if contains_any(
        &combined,
        &[
            "finance", "cfo", "cost", "econ", "budget", "roi", "capital", "pricing",
        ],
    ) {
        &ANALYTICAL_LENSES[3]
    } else if contains_any(
        &combined,
        &[
            "arch", "system", "infra", "eng", "platform", "sre", "scale", "tech",
        ],
    ) {
        &ANALYTICAL_LENSES[0]
    } else {
        let key = format!("{}:{}", p.id, p.name);
        &ANALYTICAL_LENSES[(fnv1a_32(key.as_bytes()) as usize) % ANALYTICAL_LENSES.len()]
    }
}

/// Deterministic offline persona-differentiated analytical runner used when no
/// live LLM model is attached.
pub fn default_persona_runner(req: &PersonaPromptRequest) -> PersonaPromptResponse {
    let lens = select_lens(&req.persona);
    const MODEL_USED: &str = "deterministic-warroom-v1";

    match req.phase.as_str() {
        PHASE_BLIND => {
            let key = format!("{}:{}", req.session_id, req.persona.id);
            let jitter = (fnv1a_32(key.as_bytes()) % 9) as i32 - 4;
            let conf = (lens.base_conf + jitter).clamp(45, 92);
            let stance = format!("{} for {:?}", lens.stance_prefix, req.title);
            let summary = format!(
                "{} ({}) recommends: {} (confidence {}%).",
                req.persona.name, lens.name, lens.stance_prefix, conf
            );
            let assumptions = vec![lens.assumption.to_string(), lens.second_assump.to_string()];
            let risks = vec![
                lens.primary_risk.to_string(),
                lens.secondary_risk.to_string(),
            ];

            let mut md = format!(
                "### Position — {} ({})\n\n**Stance:** {stance}\n\n**Prompt under review:** {}\n\n",
                req.persona.name, lens.name, req.prompt
            );
            if !req.context_summary.trim().is_empty() {
                md.push_str(&format!(
                    "**Context factored in:** {}\n\n",
                    req.context_summary
                ));
            }
            md.push_str("#### Key Assumptions\n");
            for a in &assumptions {
                md.push_str(&format!("- {a}\n"));
            }
            md.push_str("\n#### Primary Failure Modes\n");
            for r in &risks {
                md.push_str(&format!("- {r}\n"));
            }

            PersonaPromptResponse {
                stance,
                confidence_pct: conf,
                summary,
                body_markdown: md,
                assumptions,
                risks,
                model_used: MODEL_USED.into(),
                ..Default::default()
            }
        }
        PHASE_RED_TEAM => {
            let target = req.sibling_entries.iter().max_by_key(|e| e.confidence_pct);

            let (target_id, target_persona, weak_point, target_conf) = match target {
                Some(t) => {
                    let wp = t
                        .assumptions
                        .first()
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .or_else(|| (!t.summary.is_empty()).then(|| t.summary.clone()))
                        .unwrap_or_else(|| "its unstated core assumption".into());
                    (Some(t.id), t.persona_name.clone(), wp, t.confidence_pct)
                }
                None => (
                    None,
                    String::new(),
                    "its unstated core assumption".into(),
                    70,
                ),
            };

            let stance = format!(
                "Challenge {target_persona}'s position: {}",
                lens.critique_angle
            );
            let conf = (lens.base_conf - 3).clamp(40, 88);
            let summary = format!(
                "{} red-teams {target_persona} ({target_conf}% confidence): {}.",
                req.persona.name, lens.critique_angle
            );
            let assumptions = vec![format!(
                "If {weak_point:?} fails in practice, {target_persona}'s plan has no low-cost recovery path."
            )];
            let risks = vec![
                format!(
                    "Adopting {target_persona}'s recommendation at {target_conf}% confidence risks {}",
                    lens.primary_risk.to_lowercase()
                ),
                lens.secondary_risk.to_string(),
            ];
            let md = format!(
                "### Red-Team Critique — {} challenging {target_persona}\n\n\
                 **Targeted Assumption:** {weak_point}\n\n\
                 **Core Objection:** From the {} lens, {target_persona}'s proposal {}.\n\n\
                 **Stress-Test Risk:** {}\n",
                req.persona.name, lens.name, lens.critique_angle, risks[0]
            );
            PersonaPromptResponse {
                stance,
                confidence_pct: conf,
                summary,
                body_markdown: md,
                assumptions,
                risks,
                target_entry_id: target_id,
                target_persona,
                model_used: MODEL_USED.into(),
                ..Default::default()
            }
        }
        _ => {
            let avg_conf = if req.all_blind_entries.is_empty() {
                65
            } else {
                let sum: i32 = req.all_blind_entries.iter().map(|e| e.confidence_pct).sum();
                (sum / req.all_blind_entries.len() as i32 - 3).clamp(50, 90)
            };
            let summary = format!(
                "Synthesized {} blind position papers and {} red-team critiques for {:?}.",
                req.all_blind_entries.len(),
                req.all_red_team_entries.len(),
                req.title
            );
            PersonaPromptResponse {
                stance: format!(
                    "Proceed with a time-boxed, reversible pilot for {:?} gated by explicit kill criteria",
                    req.title
                ),
                confidence_pct: avg_conf,
                summary: summary.clone(),
                body_markdown: summary,
                model_used: MODEL_USED.into(),
                ..Default::default()
            }
        }
    }
}

pub(crate) fn build_synthesis(
    sess: &Session,
    blind_entries: &[Entry],
    red_team_entries: &[Entry],
    synth_resp: Option<&PersonaPromptResponse>,
) -> Synthesis {
    let mut sorted_blind = blind_entries.to_vec();
    sorted_blind.sort_by(|a, b| {
        b.confidence_pct
            .cmp(&a.confidence_pct)
            .then_with(|| a.persona_name.cmp(&b.persona_name))
    });

    let mut avg_conf = if blind_entries.is_empty() {
        65
    } else {
        let sum: i32 = blind_entries.iter().map(|e| e.confidence_pct).sum();
        let discount = if red_team_entries.is_empty() { 0 } else { 3 };
        (sum / blind_entries.len() as i32 - discount).clamp(1, 99)
    };

    let recommended_bet = synth_resp
        .map(|r| r.stance.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| sorted_blind.first().map(|e| e.stance.clone()))
        .unwrap_or_default();

    if let Some(r) = synth_resp
        && (1..=99).contains(&r.confidence_pct)
    {
        avg_conf = r.confidence_pct;
    }

    let mut consensus = synth_resp
        .map(|r| clean_string_slice(&r.consensus_points))
        .unwrap_or_default();
    if consensus.is_empty() {
        consensus.push(format!(
            "All {} personas independently evaluated {:?} before cross-examination.",
            blind_entries.len(),
            sess.title
        ));
        if !blind_entries.is_empty() {
            consensus.push(
                "Reversible staging and explicit observability reduce downside exposure.".into(),
            );
        }
        if !red_team_entries.is_empty() {
            consensus.push(format!(
                "{} adversarial red-team critiques surfaced concrete pre-commit kill criteria.",
                red_team_entries.len()
            ));
        }
    }

    let mut tradeoffs: Vec<TradeoffRow> = synth_resp
        .map(|r| {
            r.tradeoff_matrix
                .iter()
                .filter(|row| !row.option.trim().is_empty())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if tradeoffs.is_empty() {
        for (i, e) in sorted_blind.iter().enumerate() {
            let downside = e
                .risks
                .first()
                .cloned()
                .unwrap_or_else(|| "Execution and coordination risk.".into());
            let upside = if e.summary.is_empty() {
                e.stance.clone()
            } else {
                e.summary.clone()
            };
            let lower_stance = e.stance.to_lowercase();
            tradeoffs.push(TradeoffRow {
                option: format!("{}'s proposal: {}", e.persona_name, e.stance),
                upside,
                downside,
                reversible: i == 0
                    || lower_stance.contains("reversible")
                    || lower_stance.contains("incremental")
                    || lower_stance.contains("pilot"),
                time_to_signal: "2–4 weeks".into(),
            });
        }
    }

    let mut dissent: Vec<DissentItem> = red_team_entries
        .iter()
        .map(|rt| DissentItem {
            persona_id: rt.persona_id,
            persona_name: rt.persona_name.clone(),
            persona_color: rt.persona_color.clone(),
            stance: rt.stance.clone(),
            confidence_pct: rt.confidence_pct,
            objection: rt.summary.clone(),
            key_risk: rt.risks.first().cloned().unwrap_or_default(),
        })
        .collect();
    if dissent.is_empty()
        && sorted_blind.len() > 1
        && let Some(last) = sorted_blind.last()
    {
        dissent.push(DissentItem {
            persona_id: last.persona_id,
            persona_name: last.persona_name.clone(),
            persona_color: last.persona_color.clone(),
            stance: last.stance.clone(),
            confidence_pct: last.confidence_pct,
            objection: last.summary.clone(),
            key_risk: last.risks.first().cloned().unwrap_or_default(),
        });
    }

    let mut kill_criteria = synth_resp
        .map(|r| clean_string_slice(&r.suggested_kill_criteria))
        .unwrap_or_default();
    if kill_criteria.is_empty() {
        let mut seen = HashSet::new();
        for rt in red_team_entries {
            for r in &rt.risks {
                if !r.is_empty() && seen.insert(r.clone()) && kill_criteria.len() < 4 {
                    kill_criteria.push(format!("Abort or roll back if: {r}"));
                }
            }
        }
        if kill_criteria.is_empty() {
            for b in blind_entries {
                for r in &b.risks {
                    if !r.is_empty() && seen.insert(r.clone()) && kill_criteria.len() < 3 {
                        kill_criteria.push(format!("Abort or roll back if: {r}"));
                    }
                }
            }
        }
    }

    let mut md = format!(
        "## War Room Synthesis — {}\n\n**Recommended Bet ({avg_conf}% confidence):** {recommended_bet}\n\n",
        sess.title
    );
    if let Some(r) = synth_resp {
        let body = r.body_markdown.trim();
        if !body.is_empty() {
            md.push_str(&format!("{body}\n\n"));
        }
    }
    md.push_str("### Consensus Points\n");
    for c in &consensus {
        md.push_str(&format!("- {c}\n"));
    }
    if !dissent.is_empty() {
        md.push_str("\n### Dissent Register\n");
        for d in &dissent {
            md.push_str(&format!(
                "- **{} ({}%):** {}\n",
                d.persona_name, d.confidence_pct, d.objection
            ));
        }
    }
    if !kill_criteria.is_empty() {
        md.push_str("\n### Suggested Kill Criteria\n");
        for k in &kill_criteria {
            md.push_str(&format!("- {k}\n"));
        }
    }

    Synthesis {
        recommended_bet,
        recommended_confidence_pct: avg_conf,
        consensus_points: consensus,
        tradeoff_matrix: tradeoffs,
        dissent_register: dissent,
        suggested_kill_criteria: kill_criteria,
        summary_markdown: md,
    }
}

pub fn grade_brier(brier: f64) -> &'static str {
    if brier <= 0.10 {
        "Oracle"
    } else if brier <= 0.18 {
        "Well-Calibrated"
    } else if brier <= 0.25 {
        "Fair"
    } else {
        "Overconfident"
    }
}

pub(crate) fn dedupe_uuids(in_list: &[Uuid]) -> Vec<Uuid> {
    let mut out = Vec::with_capacity(in_list.len());
    let mut seen = HashSet::with_capacity(in_list.len());
    for &id in in_list {
        if !id.is_nil() && seen.insert(id) {
            out.push(id);
        }
    }
    out
}

pub(crate) fn clean_string_slice(in_list: &[String]) -> Vec<String> {
    in_list
        .iter()
        .filter_map(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        })
        .collect()
}

pub(crate) fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in title.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "decision".to_string()
    } else if trimmed.len() > 64 {
        trimmed[..64].trim_matches('-').to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub(crate) fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}
