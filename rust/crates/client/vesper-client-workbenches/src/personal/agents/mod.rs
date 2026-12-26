//! Module root for `domains/personal/agents`.
//! Exposes a single coarse JSON FFI entry point `pe_agents_call` so UniFFI bindings stay compact.

pub mod automations;
pub mod checkpoints;
pub mod doctor;
pub mod evals;
pub mod folder_sync;
pub mod local_models;
pub mod messaging;
pub mod search;
pub mod skills;
pub(crate) mod util;
pub mod war_room;

/// Coarse JSON FFI entry point for all Personal Agents & Ops workbench operations
/// (War Room, Evals, Automations, Local Models, Folder Sync, Semantic Search / Related Context,
/// Skill Proposals / Mining, Messaging Bridge, Turn Checkpoints, and Doctor / Heartbeat / Capability Profiles).
#[uniffi::export]
pub fn pe_agents_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("war_room.") {
        war_room::dispatch(&op, &input_json)
    } else if op.starts_with("evals.") {
        evals::dispatch(&op, &input_json)
    } else if op.starts_with("automations.") {
        automations::dispatch(&op, &input_json)
    } else if op.starts_with("local_models.") {
        local_models::dispatch(&op, &input_json)
    } else if op.starts_with("folder_sync.") {
        folder_sync::dispatch(&op, &input_json)
    } else if op.starts_with("search.") {
        search::dispatch(&op, &input_json)
    } else if op.starts_with("skills.") {
        skills::dispatch(&op, &input_json)
    } else if op.starts_with("messaging.") {
        messaging::dispatch(&op, &input_json)
    } else if op.starts_with("checkpoints.") {
        checkpoints::dispatch(&op, &input_json)
    } else if op.starts_with("doctor.") {
        doctor::dispatch(&op, &input_json)
    } else {
        Err(format!("unknown pe_agents_call op: {op}"))
    };

    match result {
        Ok(json) => json,
        Err(err) => serde_json::json!({ "error": err }).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatcher_routes_every_namespace() {
        let wr = pe_agents_call(
            "war_room.phase_meta".to_string(),
            r#"{"value":"blind"}"#.to_string(),
        );
        assert!(wr.contains("Blind Position Papers"));

        let ev = pe_agents_call(
            "evals.format_percent".to_string(),
            r#"{"value":0.875}"#.to_string(),
        );
        assert!(ev.contains("87.5%"));

        let auto = pe_agents_call(
            "automations.condition_op_label".to_string(),
            r#"{"op":"matches"}"#.to_string(),
        );
        assert!(auto.contains("Regex matches"));

        let lm = pe_agents_call(
            "local_models.default_base_url".to_string(),
            r#"{"kind":"ollama"}"#.to_string(),
        );
        assert!(lm.contains("11434"));

        let fs = pe_agents_call(
            "folder_sync.direction_label".to_string(),
            r#"{"value":"pull_only"}"#.to_string(),
        );
        assert!(fs.contains("Disk → Vesper"));

        let sr = pe_agents_call(
            "search.similarity_badge".to_string(),
            r#"{"score":0.824}"#.to_string(),
        );
        assert!(sr.contains("82%"));

        let sk = pe_agents_call(
            "skills.route_path".to_string(),
            r#"{"route":"proposals"}"#.to_string(),
        );
        assert!(sk.contains("/skill-proposals"));

        let msg = pe_agents_call(
            "messaging.route_path".to_string(),
            r#"{"route":"config"}"#.to_string(),
        );
        assert!(msg.contains("/messaging-bridge/config"));

        let cp = pe_agents_call(
            "checkpoints.route_path".to_string(),
            r#"{"route":"preview","id":"cp-1"}"#.to_string(),
        );
        assert!(cp.contains("/checkpoints/cp-1/preview"));

        let doc = pe_agents_call(
            "doctor.route_path".to_string(),
            r#"{"route":"doctor_report"}"#.to_string(),
        );
        assert!(doc.contains("/doctor"));

        let unknown = pe_agents_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }
}
