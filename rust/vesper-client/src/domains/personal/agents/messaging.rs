//! Messaging Bridge URL, validation, and formatting helpers (`MessagingBridgeAPI.swift`).

use serde::Deserialize;

pub fn api_route_path(route: &str) -> Result<&'static str, String> {
    match route {
        "config" => Ok("/messaging-bridge/config"),
        "test" => Ok("/messaging-bridge/test"),
        "triage" => Ok("/messaging-bridge/triage"),
        other => Err(format!("unknown messaging route: {other}")),
    }
}

pub fn is_valid_hhmm(value: &str) -> bool {
    let trimmed = value.trim();
    let Some((h_str, m_str)) = trimmed.split_once(':') else {
        return false;
    };
    if h_str.len() != 2 || m_str.len() != 2 {
        return false;
    }
    let Ok(hh) = h_str.parse::<u8>() else {
        return false;
    };
    let Ok(mm) = m_str.parse::<u8>() else {
        return false;
    };
    hh < 24 && mm < 60
}

pub fn normalize_allowlisted_senders(senders: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for sender in senders {
        let trimmed = sender.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
}

#[derive(Deserialize)]
struct TimeReq {
    value: String,
}

#[derive(Deserialize)]
struct SendersReq {
    senders: Vec<String>,
}

#[uniffi::export]
pub fn pe_msg_route_path(route: String) -> Option<String> {
    api_route_path(&route).ok().map(str::to_string)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "messaging.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route)?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        "messaging.validate_hhmm" => {
            let req: TimeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "valid": is_valid_hhmm(&req.value) }))
                .map_err(|e| e.to_string())
        }
        "messaging.normalize_senders" => {
            let req: SendersReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "senders": normalize_allowlisted_senders(&req.senders)
            }))
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown messaging op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_routes_and_validates_config_helpers() {
        assert_eq!(
            api_route_path("config").unwrap(),
            "/messaging-bridge/config"
        );
        assert_eq!(api_route_path("test").unwrap(), "/messaging-bridge/test");
        assert_eq!(
            api_route_path("triage").unwrap(),
            "/messaging-bridge/triage"
        );
        assert!(api_route_path("nope").is_err());

        assert!(is_valid_hhmm("22:00"));
        assert!(is_valid_hhmm("07:30"));
        assert!(!is_valid_hhmm("24:00"));
        assert!(!is_valid_hhmm("7:00"));

        assert_eq!(
            normalize_allowlisted_senders(&[
                " +15551234567 ".to_string(),
                "".to_string(),
                "+15551234567".to_string(),
            ]),
            vec!["+15551234567".to_string()]
        );
    }
}
