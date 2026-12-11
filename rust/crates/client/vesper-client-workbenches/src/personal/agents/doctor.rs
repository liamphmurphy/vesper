//! Doctor, Heartbeat Digest, and Capability Profiles URL and summary helpers (`DoctorAndPolishAPI.swift`).

use serde::Deserialize;

pub fn api_route_path(route: &str) -> Result<&'static str, String> {
    match route {
        "doctor_report" => Ok("/doctor"),
        "doctor_repair" => Ok("/doctor/repair"),
        "heartbeat_config" => Ok("/heartbeat/config"),
        "heartbeat_run" => Ok("/heartbeat/run"),
        "heartbeat_digests" => Ok("/heartbeat/digests"),
        "capability_profiles" => Ok("/capability-profiles"),
        "capability_profiles_assign" => Ok("/capability-profiles/assign"),
        other => Err(format!("unknown doctor route: {other}")),
    }
}

pub fn check_status_tone(status: &str) -> &'static str {
    match status.trim().to_lowercase().as_str() {
        "ok" => "done",
        "warn" | "warning" => "human",
        "error" | "fail" | "failed" => "blocked",
        _ => "neutral",
    }
}

pub fn report_summary(statuses: &[String]) -> String {
    if statuses.is_empty() {
        return "No checks run.".to_string();
    }
    let mut ok = 0usize;
    let mut warn = 0usize;
    let mut err = 0usize;
    for s in statuses {
        match s.trim().to_lowercase().as_str() {
            "ok" => ok += 1,
            "warn" | "warning" => warn += 1,
            "error" | "fail" | "failed" => err += 1,
            _ => {}
        }
    }
    format!("{ok} ok · {warn} warn · {err} error")
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
}

#[derive(Deserialize)]
struct StatusReq {
    status: String,
}

#[derive(Deserialize)]
struct ReportSummaryReq {
    statuses: Vec<String>,
}

#[uniffi::export]
pub fn pe_doc_route_path(route: String) -> Option<String> {
    api_route_path(&route).ok().map(str::to_string)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "doctor.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route)?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        "doctor.check_status_tone" => {
            let req: StatusReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "tone": check_status_tone(&req.status)
            }))
            .map_err(|e| e.to_string())
        }
        "doctor.report_summary" => {
            let req: ReportSummaryReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "summary": report_summary(&req.statuses)
            }))
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown doctor op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_routes_and_summarizes_checks() {
        assert_eq!(api_route_path("doctor_report").unwrap(), "/doctor");
        assert_eq!(api_route_path("doctor_repair").unwrap(), "/doctor/repair");
        assert_eq!(api_route_path("heartbeat_run").unwrap(), "/heartbeat/run");
        assert_eq!(
            api_route_path("capability_profiles").unwrap(),
            "/capability-profiles"
        );
        assert_eq!(
            api_route_path("capability_profiles_assign").unwrap(),
            "/capability-profiles/assign"
        );

        assert_eq!(check_status_tone("ok"), "done");
        assert_eq!(check_status_tone("warn"), "human");
        assert_eq!(check_status_tone("error"), "blocked");
        assert_eq!(check_status_tone("other"), "neutral");

        assert_eq!(
            report_summary(&["ok".to_string(), "warn".to_string(), "error".to_string()]),
            "1 ok · 1 warn · 1 error"
        );
        assert_eq!(report_summary(&[]), "No checks run.");
    }
}
