//! Skill Proposals, Skill Mining Jobs, Learning Header Pill, and API path helpers (`SkillProposalsAPI.swift`).

use serde::{Deserialize, Serialize};

use super::util::percent_encode_path_segment;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalDisplayInput {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub project_key: Option<String>,
    #[serde(default)]
    pub replaces_skill: Option<String>,
    #[serde(default)]
    pub guard_status: String,
    #[serde(default)]
    pub resolved_skill_count: i64,
    #[serde(default)]
    pub max_skills: i64,
    #[serde(default)]
    pub source_kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProposalDisplayOut {
    pub is_flagged: bool,
    pub is_curator_cleanup: bool,
    pub is_auto_mined: bool,
    pub hits_capacity: bool,
    pub source_badge_label: Option<String>,
    pub scope_display_label: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MiningJobDisplayInput {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub source_kind: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MiningJobDisplayOut {
    pub is_running: bool,
    pub is_queued: bool,
    pub is_active: bool,
    pub source_label: String,
    pub activity_headline: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HeaderPillSummaryOut {
    pub phase: String,
    pub label: String,
    pub detail: String,
    pub active_count: usize,
    pub pending_proposal_count: usize,
}

pub fn proposal_display(input: &ProposalDisplayInput) -> ProposalDisplayOut {
    let is_flagged = input.guard_status == "flagged";
    let is_curator_cleanup = input.kind == "curator_cleanup";
    let is_auto_mined = input.kind == "auto_mined";
    let hits_capacity = input.resolved_skill_count >= input.max_skills
        && input.replaces_skill.as_deref().unwrap_or("").is_empty();

    let source_badge_label = match input.source_kind.as_deref() {
        Some("pr_gate_remediation") => Some("From PR gate fix".to_string()),
        Some("turn_rollback") => Some("From rollback".to_string()),
        Some("course_correction") => Some("From correction".to_string()),
        Some("ci_failure_resolved") => Some("From CI fix".to_string()),
        Some("manual") => Some("Mined from chat".to_string()),
        Some("curator") => Some("Curator".to_string()),
        _ => {
            if is_auto_mined {
                Some("Auto-learned".to_string())
            } else {
                None
            }
        }
    };

    let scope_display_label = match input.scope.as_str() {
        "project" => {
            if let Some(key) = input.project_key.as_deref()
                && !key.is_empty()
            {
                format!("project · {} ({key})", input.target_id)
            } else {
                format!("project · {}", input.target_id)
            }
        }
        "space" => "space".to_string(),
        "persona" | "global" => "persona".to_string(),
        "workspace" => "workspace".to_string(),
        other => {
            if input.target_id.is_empty() {
                other.to_string()
            } else {
                format!("{other} · {}", input.target_id)
            }
        }
    };

    ProposalDisplayOut {
        is_flagged,
        is_curator_cleanup,
        is_auto_mined,
        hits_capacity,
        source_badge_label,
        scope_display_label,
    }
}

pub fn mining_job_display(input: &MiningJobDisplayInput) -> MiningJobDisplayOut {
    let is_running = input.status == "running";
    let is_queued = input.status == "queued";
    let is_active = is_running || is_queued;

    let source_label = match input.source_kind.as_str() {
        "pr_gate_remediation" => "PR gate fix".to_string(),
        "turn_rollback" => "turn rollback".to_string(),
        "course_correction" => "course correction".to_string(),
        "ci_failure_resolved" => "CI fix".to_string(),
        "manual" => "this chat".to_string(),
        other => other.to_string(),
    };

    let activity_headline = if is_running {
        format!("Learning from {source_label}…")
    } else if is_queued {
        if input.source_kind == "turn_rollback" {
            "Waiting for fix after rollback to learn…".to_string()
        } else {
            format!("Queued to learn from {source_label}…")
        }
    } else if input.status == "proposed" {
        format!("Learned skill from {source_label}")
    } else if input.status == "skipped" {
        format!("Reviewed {source_label} — no new skill needed")
    } else {
        format!("Skill learning failed ({source_label})")
    };

    MiningJobDisplayOut {
        is_running,
        is_queued,
        is_active,
        source_label,
        activity_headline,
    }
}

pub fn header_pill_summary(
    jobs: &[MiningJobDisplayInput],
    proposal_kinds: &[String],
) -> Option<HeaderPillSummaryOut> {
    let running: Vec<MiningJobDisplayOut> = jobs
        .iter()
        .map(mining_job_display)
        .filter(|j| j.is_running)
        .collect();
    let queued: Vec<MiningJobDisplayOut> = jobs
        .iter()
        .map(mining_job_display)
        .filter(|j| j.is_queued)
        .collect();
    let active_count = running.len() + queued.len();

    if let Some(first) = running.first() {
        return Some(HeaderPillSummaryOut {
            phase: "learning".to_string(),
            label: "Learning…".to_string(),
            detail: first.activity_headline.clone(),
            active_count,
            pending_proposal_count: proposal_kinds.len(),
        });
    }
    if let Some(first) = queued.first() {
        return Some(HeaderPillSummaryOut {
            phase: "queued".to_string(),
            label: "Learning soon…".to_string(),
            detail: first.activity_headline.clone(),
            active_count,
            pending_proposal_count: proposal_kinds.len(),
        });
    }
    if !proposal_kinds.is_empty() {
        let n = proposal_kinds.len();
        let learned_any = proposal_kinds.iter().any(|k| k == "auto_mined");
        let label = if learned_any {
            if n == 1 {
                "Learned 1 skill".to_string()
            } else {
                format!("Learned {n} skills")
            }
        } else if n == 1 {
            "1 skill proposal".to_string()
        } else {
            format!("{n} skill proposals")
        };
        return Some(HeaderPillSummaryOut {
            phase: "learned".to_string(),
            label,
            detail: "Review and approve staged skills below".to_string(),
            active_count: 0,
            pending_proposal_count: n,
        });
    }
    None
}

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "proposals" => Ok("/skill-proposals".to_string()),
        "approve" => Ok(format!("/skill-proposals/{escaped}/approve")),
        "reject" => Ok(format!("/skill-proposals/{escaped}/reject")),
        "curator_pass" => Ok("/skill-proposals/curator-pass".to_string()),
        "active_skills" => Ok("/active-skills".to_string()),
        "active_skill" => Ok(format!("/active-skills/{escaped}")),
        "mining_jobs" => Ok("/skill-mining-jobs".to_string()),
        "trigger_mining" => Ok("/skill-mining-jobs/trigger".to_string()),
        other => Err(format!("unknown skills route: {other}")),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeaderPillReq {
    #[serde(default)]
    jobs: Vec<MiningJobDisplayInput>,
    #[serde(default)]
    proposal_kinds: Vec<String>,
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeSkillProposalDisplayInput {
    pub kind: String,
    pub scope: String,
    pub target_id: String,
    pub project_key: Option<String>,
    pub replaces_skill: Option<String>,
    pub guard_status: String,
    pub resolved_skill_count: i64,
    pub max_skills: i64,
    pub source_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeSkillProposalDisplay {
    pub is_flagged: bool,
    pub is_curator_cleanup: bool,
    pub is_auto_mined: bool,
    pub hits_capacity: bool,
    pub source_badge_label: Option<String>,
    pub scope_display_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeSkillMiningJobDisplayInput {
    pub status: String,
    pub source_kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeSkillMiningJobDisplay {
    pub is_running: bool,
    pub is_queued: bool,
    pub is_active: bool,
    pub source_label: String,
    pub activity_headline: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeSkillHeaderPillSummary {
    pub phase: String,
    pub label: String,
    pub detail: String,
    pub active_count: i64,
    pub pending_proposal_count: i64,
}

#[uniffi::export]
pub fn pe_skill_proposal_display(input: PeSkillProposalDisplayInput) -> PeSkillProposalDisplay {
    let out = proposal_display(&ProposalDisplayInput {
        kind: input.kind,
        scope: input.scope,
        target_id: input.target_id,
        project_key: input.project_key,
        replaces_skill: input.replaces_skill,
        guard_status: input.guard_status,
        resolved_skill_count: input.resolved_skill_count,
        max_skills: input.max_skills,
        source_kind: input.source_kind,
    });
    PeSkillProposalDisplay {
        is_flagged: out.is_flagged,
        is_curator_cleanup: out.is_curator_cleanup,
        is_auto_mined: out.is_auto_mined,
        hits_capacity: out.hits_capacity,
        source_badge_label: out.source_badge_label,
        scope_display_label: out.scope_display_label,
    }
}

#[uniffi::export]
pub fn pe_skill_mining_job_display(input: PeSkillMiningJobDisplayInput) -> PeSkillMiningJobDisplay {
    let out = mining_job_display(&MiningJobDisplayInput {
        status: input.status,
        source_kind: input.source_kind,
    });
    PeSkillMiningJobDisplay {
        is_running: out.is_running,
        is_queued: out.is_queued,
        is_active: out.is_active,
        source_label: out.source_label,
        activity_headline: out.activity_headline,
    }
}

#[uniffi::export]
pub fn pe_skill_header_pill_summary(
    jobs: Vec<PeSkillMiningJobDisplayInput>,
    proposal_kinds: Vec<String>,
) -> Option<PeSkillHeaderPillSummary> {
    let raw_jobs: Vec<MiningJobDisplayInput> = jobs
        .into_iter()
        .map(|j| MiningJobDisplayInput {
            status: j.status,
            source_kind: j.source_kind,
        })
        .collect();
    header_pill_summary(&raw_jobs, &proposal_kinds).map(|s| PeSkillHeaderPillSummary {
        phase: s.phase,
        label: s.label,
        detail: s.detail,
        active_count: s.active_count as i64,
        pending_proposal_count: s.pending_proposal_count as i64,
    })
}

#[uniffi::export]
pub fn pe_skill_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "skills.proposal_display" => {
            let req: ProposalDisplayInput =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&proposal_display(&req)).map_err(|e| e.to_string())
        }
        "skills.mining_job_display" => {
            let req: MiningJobDisplayInput =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&mining_job_display(&req)).map_err(|e| e.to_string())
        }
        "skills.header_pill_summary" => {
            let req: HeaderPillReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "summary": header_pill_summary(&req.jobs, &req.proposal_kinds)
            }))
            .map_err(|e| e.to_string())
        }
        "skills.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown skills op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_proposal_flags_labels_and_header_pills() {
        let flagged = proposal_display(&ProposalDisplayInput {
            kind: "propose".to_string(),
            scope: "project".to_string(),
            target_id: "judy".to_string(),
            project_key: Some("VESPER".to_string()),
            replaces_skill: None,
            guard_status: "flagged".to_string(),
            resolved_skill_count: 30,
            max_skills: 30,
            source_kind: None,
        });
        assert!(flagged.is_flagged);
        assert!(flagged.hits_capacity);
        assert!(!flagged.is_curator_cleanup);
        assert_eq!(flagged.scope_display_label, "project · judy (VESPER)");

        let mined = proposal_display(&ProposalDisplayInput {
            kind: "auto_mined".to_string(),
            scope: "space".to_string(),
            target_id: "sp-1".to_string(),
            project_key: None,
            replaces_skill: None,
            guard_status: "clean".to_string(),
            resolved_skill_count: 3,
            max_skills: 30,
            source_kind: Some("pr_gate_remediation".to_string()),
        });
        assert!(mined.is_auto_mined);
        assert_eq!(
            mined.source_badge_label.as_deref(),
            Some("From PR gate fix")
        );
        assert_eq!(mined.scope_display_label, "space");

        let job = MiningJobDisplayInput {
            status: "running".to_string(),
            source_kind: "pr_gate_remediation".to_string(),
        };
        let jd = mining_job_display(&job);
        assert!(jd.is_running);
        assert!(jd.is_active);
        assert_eq!(jd.activity_headline, "Learning from PR gate fix…");

        let running_pill = header_pill_summary(&[job], &["auto_mined".to_string()]).unwrap();
        assert_eq!(running_pill.phase, "learning");
        assert_eq!(running_pill.label, "Learning…");

        let learned_pill = header_pill_summary(&[], &["auto_mined".to_string()]).unwrap();
        assert_eq!(learned_pill.phase, "learned");
        assert_eq!(learned_pill.label, "Learned 1 skill");

        assert!(header_pill_summary(&[], &[]).is_none());
    }
}
