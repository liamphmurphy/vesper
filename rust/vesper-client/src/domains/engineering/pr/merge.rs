//! Portable PR merge readiness, method selection, check sorting, and polling logic
//! (`PRMergeLogic.swift`).

use serde::{Deserialize, Serialize};

use super::workbench::is_check_failure;

#[derive(Debug, Clone, Default, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrCiSummary {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub failing: i64,
    #[serde(default)]
    pub pending: i64,
}

pub type CISummaryInput = EnPrCiSummary;

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrMergeInput {
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub viewer_can_merge: Option<bool>,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub head_ref: String,
    #[serde(default)]
    pub base_ref: String,
    #[serde(default)]
    pub mergeable_state: String,
    #[serde(default)]
    pub merge_methods: Vec<String>,
    #[serde(default)]
    pub ci: EnPrCiSummary,
}

pub type MergePRInput = EnPrMergeInput;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrMergeReadiness {
    pub can_merge: bool,
    pub headline: String,
    pub detail: String,
    pub tone: String,
}

pub type ReadinessOutput = EnPrMergeReadiness;

pub fn readiness(pr: &MergePRInput) -> ReadinessOutput {
    if pr.merged || pr.state == "merged" {
        return ReadinessOutput {
            can_merge: false,
            headline: "Merged".to_string(),
            detail: String::new(),
            tone: "done".to_string(),
        };
    }
    if pr.state == "closed" {
        return ReadinessOutput {
            can_merge: false,
            headline: "Closed".to_string(),
            detail: "Reopen it on GitHub to merge.".to_string(),
            tone: "neutral".to_string(),
        };
    }
    if pr.draft || pr.state == "draft" {
        return ReadinessOutput {
            can_merge: false,
            headline: "Draft".to_string(),
            detail: "Mark it ready for review on GitHub first.".to_string(),
            tone: "neutral".to_string(),
        };
    }
    if pr.viewer_can_merge == Some(false) {
        return ReadinessOutput {
            can_merge: false,
            headline: "No write access".to_string(),
            detail: format!("Your GitHub token can't merge into {}.", pr.repository),
            tone: "neutral".to_string(),
        };
    }

    let ci = &pr.ci;
    match pr.mergeable_state.to_lowercase().as_str() {
        "dirty" => ReadinessOutput {
            can_merge: false,
            headline: "Conflicts".to_string(),
            detail: format!(
                "{} conflicts with {}. Resolve them first.",
                pr.head_ref, pr.base_ref
            ),
            tone: "blocked".to_string(),
        },
        "behind" => ReadinessOutput {
            can_merge: false,
            headline: format!("Behind {}", pr.base_ref),
            detail: "Branch protection wants it up to date. Update the branch first.".to_string(),
            tone: "blocked".to_string(),
        },
        "blocked" => {
            let why = if ci.state == "failing" {
                "Required checks are failing."
            } else if ci.state == "pending" {
                "Required checks are still running."
            } else {
                "Branch protection needs more (an approving review or required checks)."
            };
            ReadinessOutput {
                can_merge: false,
                headline: "Blocked".to_string(),
                detail: why.to_string(),
                tone: if ci.state == "pending" {
                    "human".to_string()
                } else {
                    "blocked".to_string()
                },
            }
        }
        "unstable" => {
            let detail = if ci.failing > 0 {
                format!(
                    "{} {} failing, but none are required.",
                    ci.failing,
                    if ci.failing == 1 {
                        "check is"
                    } else {
                        "checks are"
                    }
                )
            } else {
                "Some checks haven't passed, but none are required.".to_string()
            };
            ReadinessOutput {
                can_merge: true,
                headline: "Mergeable, CI not green".to_string(),
                detail,
                tone: "human".to_string(),
            }
        }
        "clean" | "has_hooks" => {
            if ci.state == "pending" {
                return ReadinessOutput {
                    can_merge: true,
                    headline: "Mergeable, CI running".to_string(),
                    detail: format!("{} still running.", ci.pending),
                    tone: "human".to_string(),
                };
            }
            ReadinessOutput {
                can_merge: true,
                headline: "Ready to merge".to_string(),
                detail: if ci.state == "passing" {
                    "All checks passed.".to_string()
                } else {
                    String::new()
                },
                tone: "done".to_string(),
            }
        }
        _ => ReadinessOutput {
            can_merge: true,
            headline: "Checking mergeability".to_string(),
            detail: "GitHub is still working out whether this merges cleanly.".to_string(),
            tone: "neutral".to_string(),
        },
    }
}

pub fn methods(merge_methods: &[String]) -> Vec<String> {
    if merge_methods.is_empty() {
        vec![
            "squash".to_string(),
            "merge".to_string(),
            "rebase".to_string(),
        ]
    } else {
        merge_methods.to_vec()
    }
}

pub fn default_method(merge_methods: &[String], last_used: &str) -> String {
    let offered = methods(merge_methods);
    if offered.iter().any(|m| m == last_used) {
        last_used.to_string()
    } else {
        offered
            .into_iter()
            .next()
            .unwrap_or_else(|| "squash".to_string())
    }
}

pub fn chosen_method(merge_methods: &[String], picked: Option<&str>, last_used: &str) -> String {
    if let Some(p) = picked
        && methods(merge_methods).iter().any(|m| m == p)
    {
        return p.to_string();
    }
    default_method(merge_methods, last_used)
}

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
pub struct EnPrCheckRun {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conclusion: String,
}

pub type CheckRunInput = EnPrCheckRun;

/// Returns indices of check runs ordered failing, then running, then the rest (stable).
pub fn blocking_first(runs: &[CheckRunInput]) -> Vec<usize> {
    let rank = |run: &CheckRunInput| -> u8 {
        if run.status.to_lowercase() != "completed" {
            return 1;
        }
        let conclusion = run.conclusion.to_lowercase();
        if is_check_failure(&conclusion) || conclusion == "cancelled" {
            0
        } else {
            2
        }
    };

    let mut indexed: Vec<(usize, u8)> =
        runs.iter().enumerate().map(|(i, r)| (i, rank(r))).collect();
    indexed.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    indexed.into_iter().map(|(i, _)| i).collect()
}

pub fn method_label(method: &str) -> &'static str {
    match method {
        "squash" => "Squash and merge",
        "rebase" => "Rebase and merge",
        _ => "Create a merge commit",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct EnPrCiHeadline {
    pub label: String,
    pub symbol: String,
    pub tone: String,
}

pub type CIHeadlineOutput = EnPrCiHeadline;

pub fn ci_headline(ci: &CISummaryInput) -> CIHeadlineOutput {
    match ci.state.as_str() {
        "failing" => CIHeadlineOutput {
            label: format!("{} failing", ci.failing),
            symbol: "xmark.octagon.fill".to_string(),
            tone: "blocked".to_string(),
        },
        "pending" => CIHeadlineOutput {
            label: format!("{} running", ci.pending),
            symbol: "clock".to_string(),
            tone: "review".to_string(),
        },
        "passing" => CIHeadlineOutput {
            label: "Checks pass".to_string(),
            symbol: "checkmark.circle.fill".to_string(),
            tone: "done".to_string(),
        },
        _ => CIHeadlineOutput {
            label: "Checks".to_string(),
            symbol: "checklist".to_string(),
            tone: "neutral".to_string(),
        },
    }
}

pub fn should_poll(state: &str, ci_state: &str, mergeable_state: &str) -> bool {
    if state != "open" && state != "draft" {
        return false;
    }
    if ci_state == "pending" {
        return true;
    }
    state == "open"
        && (mergeable_state.is_empty() || mergeable_state.eq_ignore_ascii_case("unknown"))
}

// --- Typed UniFFI exports ---

#[uniffi::export]
pub fn en_pr_merge_readiness(pr: EnPrMergeInput) -> EnPrMergeReadiness {
    readiness(&pr)
}

#[uniffi::export]
pub fn en_pr_merge_methods(merge_methods: Vec<String>) -> Vec<String> {
    methods(&merge_methods)
}

#[uniffi::export]
pub fn en_pr_merge_default_method(merge_methods: Vec<String>, last_used: String) -> String {
    default_method(&merge_methods, &last_used)
}

#[uniffi::export]
pub fn en_pr_merge_chosen_method(
    merge_methods: Vec<String>,
    picked: Option<String>,
    last_used: String,
) -> String {
    chosen_method(&merge_methods, picked.as_deref(), &last_used)
}

#[uniffi::export]
pub fn en_pr_merge_blocking_first(runs: Vec<EnPrCheckRun>) -> Vec<i64> {
    blocking_first(&runs)
        .into_iter()
        .map(|i| i as i64)
        .collect()
}

#[uniffi::export]
pub fn en_pr_merge_method_label(method: String) -> String {
    method_label(&method).to_string()
}

#[uniffi::export]
pub fn en_pr_merge_ci_headline(ci: EnPrCiSummary) -> EnPrCiHeadline {
    ci_headline(&ci)
}

#[uniffi::export]
pub fn en_pr_merge_should_poll(state: String, ci_state: String, mergeable_state: String) -> bool {
    should_poll(&state, &ci_state, &mergeable_state)
}

// --- Wire structs & dispatcher ---

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MethodsReq {
    #[serde(default)]
    merge_methods: Vec<String>,
}

#[derive(Serialize)]
struct MethodsResp {
    methods: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefaultMethodReq {
    #[serde(default)]
    merge_methods: Vec<String>,
    #[serde(default)]
    last_used: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChosenMethodReq {
    #[serde(default)]
    merge_methods: Vec<String>,
    #[serde(default)]
    picked: Option<String>,
    #[serde(default)]
    last_used: String,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Deserialize)]
struct BlockingFirstReq {
    #[serde(default)]
    runs: Vec<CheckRunInput>,
}

#[derive(Serialize)]
struct IndicesResp {
    indices: Vec<usize>,
}

#[derive(Deserialize)]
struct ValueReq {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShouldPollReq {
    #[serde(default)]
    state: String,
    #[serde(default)]
    ci_state: String,
    #[serde(default)]
    mergeable_state: String,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "merge.readiness" => {
            let req: MergePRInput =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&readiness(&req)).map_err(|e| e.to_string())
        }
        "merge.methods" => {
            let req: MethodsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&MethodsResp {
                methods: methods(&req.merge_methods),
            })
            .map_err(|e| e.to_string())
        }
        "merge.default_method" => {
            let req: DefaultMethodReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: default_method(&req.merge_methods, &req.last_used),
            })
            .map_err(|e| e.to_string())
        }
        "merge.chosen_method" => {
            let req: ChosenMethodReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: chosen_method(&req.merge_methods, req.picked.as_deref(), &req.last_used),
            })
            .map_err(|e| e.to_string())
        }
        "merge.blocking_first" => {
            let req: BlockingFirstReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&IndicesResp {
                indices: blocking_first(&req.runs),
            })
            .map_err(|e| e.to_string())
        }
        "merge.method_label" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: method_label(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "merge.ci_headline" => {
            let req: CISummaryInput =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&ci_headline(&req)).map_err(|e| e.to_string())
        }
        "merge.should_poll" => {
            let req: ShouldPollReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: should_poll(&req.state, &req.ci_state, &req.mergeable_state),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown merge op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pr(state: &str, mergeable_state: &str) -> MergePRInput {
        MergePRInput {
            merged: state == "merged",
            state: state.to_string(),
            draft: state == "draft",
            viewer_can_merge: Some(true),
            repository: "acme/vesper".to_string(),
            head_ref: "feat/x".to_string(),
            base_ref: "main".to_string(),
            mergeable_state: mergeable_state.to_string(),
            merge_methods: Vec::new(),
            ci: CISummaryInput {
                state: "passing".to_string(),
                failing: 0,
                pending: 0,
            },
        }
    }

    #[test]
    fn readiness_states() {
        let ok = readiness(&sample_pr("open", "clean"));
        assert!(ok.can_merge);
        assert_eq!(ok.headline, "Ready to merge");
        assert_eq!(ok.tone, "done");

        let dirty = readiness(&sample_pr("open", "dirty"));
        assert!(!dirty.can_merge);
        assert_eq!(dirty.headline, "Conflicts");

        let mut blocked = sample_pr("open", "blocked");
        blocked.ci.state = "pending".to_string();
        let rb = readiness(&blocked);
        assert!(!rb.can_merge);
        assert_eq!(rb.tone, "human");
        assert_eq!(rb.detail, "Required checks are still running.");

        let mut unstable = sample_pr("open", "unstable");
        unstable.ci.failing = 1;
        let ru = readiness(&unstable);
        assert!(ru.can_merge);
        assert_eq!(ru.detail, "1 check is failing, but none are required.");
    }

    #[test]
    fn methods_and_blocking_sort() {
        assert_eq!(methods(&[]), vec!["squash", "merge", "rebase"]);
        assert_eq!(default_method(&["rebase".to_string()], "squash"), "rebase");
        assert_eq!(
            chosen_method(&["squash".to_string()], Some("rebase"), "merge"),
            "squash"
        );

        let runs = vec![
            CheckRunInput {
                status: "completed".to_string(),
                conclusion: "success".to_string(),
            },
            CheckRunInput {
                status: "in_progress".to_string(),
                conclusion: String::new(),
            },
            CheckRunInput {
                status: "completed".to_string(),
                conclusion: "failure".to_string(),
            },
            CheckRunInput {
                status: "completed".to_string(),
                conclusion: "cancelled".to_string(),
            },
            CheckRunInput {
                status: "completed".to_string(),
                conclusion: "skipped".to_string(),
            },
        ];
        assert_eq!(blocking_first(&runs), vec![2, 3, 1, 0, 4]);
    }

    #[test]
    fn polling_and_ci_headline() {
        assert!(should_poll("open", "pending", "clean"));
        assert!(should_poll("open", "passing", "unknown"));
        assert!(!should_poll("open", "passing", "clean"));
        assert!(!should_poll("merged", "pending", "clean"));

        assert_eq!(
            ci_headline(&CISummaryInput {
                state: "failing".to_string(),
                failing: 2,
                pending: 0,
            })
            .label,
            "2 failing"
        );
    }
}
