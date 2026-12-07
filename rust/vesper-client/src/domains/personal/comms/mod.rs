//! Module root for `domains/personal/comms`.
//! Exposes a single coarse JSON FFI entry point `pe_comms_call` so UniFFI bindings stay compact.

pub mod calendar;
pub mod compose;
pub(crate) mod date_util;
pub mod mail;
pub mod map_anchor;
pub mod map_route;
pub mod places;
pub mod recordings;

/// Coarse JSON FFI entry point for all Personal Comms & Maps operations:
/// Mail Client, Mail Compose, Calendar & Reminders, Saved Places, Recordings,
/// Map Anchor Resolution, and Map Route Query Parsing.
#[uniffi::export]
pub fn pe_comms_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("mail.") {
        mail::dispatch(&op, &input_json)
    } else if op.starts_with("compose.") {
        compose::dispatch(&op, &input_json)
    } else if op.starts_with("calendar.") {
        calendar::dispatch(&op, &input_json)
    } else if op.starts_with("places.") {
        places::dispatch(&op, &input_json)
    } else if op.starts_with("recordings.") {
        recordings::dispatch(&op, &input_json)
    } else if op.starts_with("map_anchor.") {
        map_anchor::dispatch(&op, &input_json)
    } else if op.starts_with("map_route.") {
        map_route::dispatch(&op, &input_json)
    } else {
        Err(format!("unknown pe_comms_call op: {op}"))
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
        let mail_res = pe_comms_call(
            "mail.provider_label".to_string(),
            r#"{"provider":"icloud"}"#.to_string(),
        );
        assert!(mail_res.contains("iCloud"));

        let compose_res = pe_comms_call(
            "compose.reply_subject".to_string(),
            r#"{"text":"Quarterly Review"}"#.to_string(),
        );
        assert!(compose_res.contains("Re: Quarterly Review"));

        let cal_res = pe_comms_call(
            "calendar.proposal_kind_label".to_string(),
            r#"{"kind":"create_event"}"#.to_string(),
        );
        assert!(cal_res.contains("New Event"));

        let places_res = pe_comms_call(
            "places.kind_label".to_string(),
            r#"{"kind":"stay"}"#.to_string(),
        );
        assert!(places_res.contains("Trip Stay"));

        let rec_res = pe_comms_call(
            "recordings.format_duration".to_string(),
            r#"{"ms":65000}"#.to_string(),
        );
        assert!(rec_res.contains("01:05"));

        let anchor_res = pe_comms_call(
            "map_anchor.is_virtual_location".to_string(),
            r#"{"location":"https://zoom.us/j/123"}"#.to_string(),
        );
        assert!(anchor_res.contains("true"));

        let route_res = pe_comms_call(
            "map_route.parse".to_string(),
            r#"{"raw":"drive from Home to Seattle"}"#.to_string(),
        );
        assert!(route_res.contains("Seattle"));

        let unknown = pe_comms_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }
}
