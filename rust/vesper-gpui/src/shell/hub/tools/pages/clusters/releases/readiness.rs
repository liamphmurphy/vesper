//! A point-in-time review. These observations never enable deployment.
use super::*;

struct Finding(&'static str, &'static str, String);

fn findings(report: &Value, activity: &Value) -> Vec<Finding> {
    let mut rows = Vec::new();
    let mut add = |key, title, pass: &str, fail: &str, unknown: &str| {
        let (state, detail) = match field(report, key) {
            "passed" => ("passed", pass),
            "failed" => ("failed", fail),
            _ => ("unknown", unknown),
        };
        rows.push(Finding(title, state, detail.to_owned()));
    };
    add(
        "deployment",
        "Rollout",
        "One healthy replica · Recreate",
        "Check the installed release, Deployment health and single-writer strategy.",
        "Check host access to the installed Deployment.",
    );
    add(
        "storage",
        "Blob storage",
        "Same bound volume claim",
        "Check the blob volume before changing or replacing its claim.",
        "The host could not confirm a bound volume claim.",
    );
    add(
        "permissions",
        "Host access",
        "Deployment patch and Helm release storage checks passed",
        "Check namespace permissions.",
        "Check kubectl access to patch deployments and manage Helm release Secrets.",
    );
    let backup = format!(
        "Restore tested · database, blobs and key · backup from {}",
        deployment::local_time(n(report, "backup_at"))
    );
    add(
        "backup",
        "Backup",
        &backup,
        "Restore evidence is stale, incomplete or for another target. Test a fresh backup.",
        "Ask the host operator for a restore receipt from the last 24 hours.",
    );
    add(
        "chart_signature",
        "Chart signature",
        "Cosign verified the reviewed chart archive",
        "Verify the archive and release signer before continuing.",
        "Check crane, Cosign and GHCR access on the host.",
    );
    add(
        "image_signature",
        "Image signature",
        "Cosign verified the release image digest",
        "Verify the image signer before continuing.",
        "Check the official release tag and host verification tools.",
    );

    let mode = match field(report, "migration") {
        "init_container" => "Init container",
        "hook" => "Pre-upgrade hook",
        "disabled" => "Migrations disabled",
        _ => "Unknown migration mode",
    };
    let from = n(activity, "schema_version");
    let to = n(report, "target_schema");
    let (status, detail) = if from <= 0 || to <= 0 {
        ("unknown", "Schema change unconfirmed".into())
    } else if from > to {
        (
            "failed",
            format!("Database schema {from} is newer than target {to}"),
        )
    } else if from < to {
        (
            if field(report, "migration") == "init_container" {
                "warning"
            } else {
                "failed"
            },
            format!("Schema {from} → {to} · review migrations before upgrading"),
        )
    } else {
        ("passed", format!("Schema {from} unchanged"))
    };
    rows.push(Finding("Migrations", status, format!("{mode} · {detail}")));
    let keys = ["turns", "background_runs", "workflows", "scheduled_tasks"];
    let (status, detail) = if activity["importing"] == true {
        (
            "failed",
            "Wait for the instance import to finish.".to_owned(),
        )
    } else if keys.iter().all(|k| activity[*k].is_u64()) {
        let [turns, runs, workflows, tasks] = keys.map(|k| n(activity, k));
        if [turns, runs, workflows, tasks]
            .iter()
            .any(|count| *count > 0)
        {
            (
                "warning",
                format!(
                    "Turns {turns} · background runs {runs} · workflows {workflows} · scheduled tasks {tasks}"
                ),
            )
        } else {
            (
                "passed",
                "No active work detected in this workspace".to_owned(),
            )
        }
    } else {
        (
            "unknown",
            "Could not confirm activity for this pod. Check the target workspace.".to_owned(),
        )
    };
    rows.push(Finding("Workspace", status, detail));
    rows
}

pub(super) fn panel(data: &Value, expanded: bool, cx: &Cx) -> Div {
    let review = &data["review"];
    let report = &review["readiness"];
    let version = string(&review["preview"], "version");
    let mut panel = stack().gap_2().child(
        row()
            .flex_wrap()
            .child(label("Readiness"))
            .when(report.is_object(), |r| {
                r.child(meta(format!(
                    "Checked {}",
                    deployment::local_time(n(report, "checked_at"))
                )))
            })
            .child(link(
                "recheck-control-plane",
                "Check again",
                cx,
                move |s, w, cx| s.preview_release(Control, Some(version.clone()), w, cx),
            )),
    );
    if report.is_object() {
        let checks = findings(report, &data["control_plane_activity"]);
        // Keep incomplete or failing evidence visible. A healthy cluster
        // leaves room for the actual resource changes in the first viewport.
        if checks.iter().all(|finding| finding.1 == "passed") {
            panel = panel.child(
                link(
                    "toggle-readiness",
                    format!("{} readiness checks passed", checks.len()),
                    cx,
                    |s, _, _| {
                        s.releases_mut().review.show_readiness ^= true;
                    },
                )
                .icon(if expanded {
                    Glyph::ChevronDown
                } else {
                    Glyph::ChevronRight
                })
                .text_color(rgb(GREEN))
                .justify_start(),
            );
            if !expanded {
                return panel;
            }
        }
        for Finding(title, status, detail) in checks {
            let (word, color) = match status {
                "passed" => ("✓ Passed", GREEN),
                "failed" => ("× Blocked", RED),
                "warning" => ("! Review", GOLD),
                _ => ("? Unknown", GOLD),
            };
            panel = panel.child(
                row()
                    .flex_wrap()
                    .border_t_1()
                    .border_color(rgb(hig::LINE))
                    .pt_1()
                    .child(div().w(rems(7.)).child(badge_pill(word, color, 0.12)))
                    .child(div().w(rems(9.)).child(label(title).whitespace_normal()))
                    .child(
                        div()
                            .flex_1()
                            .min_w(rems(12.))
                            .max_w_full()
                            .child(meta(detail).whitespace_normal()),
                    ),
            );
        }
    } else {
        panel = panel.child(
            meta("Readiness unavailable. Update the host runner and check again.")
                .whitespace_normal(),
        );
    }
    panel.child(label("Recovery"))
        .child(meta("Keep the current Helm revision and a tested backup. If the API stays offline, inspect the Deployment and migration logs from the host. Confirm schema compatibility before rollback. Restore the database and blobs together with the original secrets key if needed.").whitespace_normal())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_activity_and_older_schemas_do_not_pass() {
        let report = json!({"target_schema":12, "migration":"init_container"});
        let status = |activity: Value| {
            findings(&report, &activity)
                .into_iter()
                .skip(6)
                .map(|r| r.1)
                .collect::<Vec<_>>()
        };
        assert_eq!(status(Value::Null), ["unknown", "unknown"]);
        assert_eq!(
            status(json!({"schema_version":13,"turns":0})),
            ["failed", "unknown"]
        );
        assert_eq!(status(json!({"importing":true})), ["unknown", "failed"]);
        assert_eq!(
            status(
                json!({"schema_version":10,"turns":2,"background_runs":0,"workflows":0,"scheduled_tasks":0})
            ),
            ["warning", "warning"]
        );
    }
}
