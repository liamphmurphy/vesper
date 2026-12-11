//! Push request placement in a chat transcript (`ChatPushPlacement.swift`).

use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPlaceablePushInput {
    pub id: String,
    pub state_raw: String,
    pub error: Option<String>,
    pub created_at: String,
    pub run_id: Option<String>,
    pub message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPushAnchorMessageInput {
    pub id: String,
    pub is_user: bool,
    pub is_assistant: bool,
    pub created_at: String,
    pub run_id: Option<String>,
    pub turn_seq: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPlacedPushBucket {
    pub message_id: String,
    pub push_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPlacedPushResult {
    pub by_message: Vec<CcChatPlacedPushBucket>,
    pub after_message: Vec<CcChatPlacedPushBucket>,
    pub leading: Vec<String>,
    pub trailing: Vec<String>,
    pub live: Vec<String>,
}

fn append_bucket(buckets: &mut Vec<CcChatPlacedPushBucket>, message_id: &str, push_id: String) {
    if let Some(bucket) = buckets.iter_mut().find(|b| b.message_id == message_id) {
        bucket.push_ids.push(push_id);
    } else {
        buckets.push(CcChatPlacedPushBucket {
            message_id: message_id.to_string(),
            push_ids: vec![push_id],
        });
    }
}

/// Parses an ISO-8601 / RFC3339 timestamp into milliseconds since Unix epoch.
/// Returns `None` for empty or unparseable timestamps.
pub(crate) fn parse_iso_millis(raw: &str) -> Option<i64> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ' {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let minute: i64 = s[14..16].parse().ok()?;
    let second: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut idx = 19;
    let mut millis: i64 = 0;
    if idx < bytes.len() && bytes[idx] == b'.' {
        idx += 1;
        let frac_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac = &s[frac_start..idx];
        let mut scale = 100i64;
        for b in frac.bytes().take(3) {
            millis += i64::from(b - b'0') * scale;
            scale /= 10;
        }
    }

    let mut offset_secs: i64 = 0;
    if idx < bytes.len() {
        match bytes[idx] {
            b'Z' | b'z' => {}
            b'+' | b'-' => {
                let sign = if bytes[idx] == b'+' { 1 } else { -1 };
                let tz = &s[idx + 1..];
                let (oh, om): (i64, i64) = if tz.len() >= 5 && tz.as_bytes()[2] == b':' {
                    (tz[0..2].parse().ok()?, tz[3..5].parse().ok()?)
                } else if tz.len() >= 4 {
                    (tz[0..2].parse().ok()?, tz[2..4].parse().ok()?)
                } else {
                    return None;
                };
                offset_secs = sign * (oh * 3600 + om * 60);
            }
            _ => return None,
        }
    }

    let days = days_from_civil(year, month as i64, day as i64);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs;
    Some(secs * 1000 + millis)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[uniffi::export]
pub fn cc_chat_push_placement_place(
    requests: Vec<CcChatPlaceablePushInput>,
    messages: Vec<CcChatPushAnchorMessageInput>,
    running: bool,
    current_run_id: Option<String>,
    has_more: bool,
) -> CcChatPlacedPushResult {
    let mut out = CcChatPlacedPushResult {
        by_message: Vec::new(),
        after_message: Vec::new(),
        leading: Vec::new(),
        trailing: Vec::new(),
        live: Vec::new(),
    };

    let shown: Vec<&CcChatPlaceablePushInput> = requests
        .iter()
        .filter(|r| r.state_raw != "declined" || !r.error.as_deref().unwrap_or("").is_empty())
        .collect();
    if shown.is_empty() {
        return out;
    }

    let message_ids: HashSet<&str> = messages.iter().map(|m| m.id.as_str()).collect();
    let message_dates: Vec<Option<i64>> = messages
        .iter()
        .map(|m| parse_iso_millis(&m.created_at))
        .collect();
    let first_at = message_dates.first().copied().flatten();
    let last_at = message_dates.last().copied().flatten();

    for request in shown {
        if let Some(ref message_id) = request.message_id
            && message_ids.contains(message_id.as_str())
        {
            append_bucket(&mut out.by_message, message_id, request.id.clone());
            continue;
        }

        let request_at = parse_iso_millis(&request.created_at);
        if request.message_id.is_some()
            && has_more
            && let (Some(first_at), Some(request_at)) = (first_at, request_at)
            && request_at < first_at
        {
            continue;
        }

        let after_last = if let Some(last_at) = last_at
            && !messages.is_empty()
        {
            request_at.map(|t| t >= last_at).unwrap_or(false)
        } else {
            true
        };
        if request.message_id.is_none()
            && running
            && (request.run_id.is_none() || request.run_id == current_run_id)
            && after_last
        {
            out.live.push(request.id.clone());
            continue;
        }

        let Some(request_at) = request_at else {
            out.trailing.push(request.id.clone());
            continue;
        };
        let Some(idx) = message_dates
            .iter()
            .position(|d| d.map(|t| t >= request_at).unwrap_or(false))
        else {
            out.trailing.push(request.id.clone());
            continue;
        };

        let anchor = &messages[idx];
        if !anchor.is_user {
            let mut end = idx;
            while anchor.is_assistant
                && let Some(ref run_id) = anchor.run_id
                && end + 1 < messages.len()
                && messages[end + 1].is_assistant
                && messages[end + 1].run_id.as_deref() == Some(run_id.as_str())
                && messages[end + 1].turn_seq == anchor.turn_seq
            {
                end += 1;
            }
            append_bucket(&mut out.by_message, &messages[end].id, request.id.clone());
            continue;
        }

        if idx == 0 {
            out.leading.push(request.id.clone());
        } else if !messages[idx - 1].is_user {
            append_bucket(
                &mut out.by_message,
                &messages[idx - 1].id,
                request.id.clone(),
            );
        } else {
            append_bucket(
                &mut out.after_message,
                &messages[idx - 1].id,
                request.id.clone(),
            );
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(
        id: &str,
        role: &str,
        created_at: &str,
        run_id: Option<&str>,
        turn_seq: Option<i64>,
    ) -> CcChatPushAnchorMessageInput {
        CcChatPushAnchorMessageInput {
            id: id.into(),
            is_user: role == "user",
            is_assistant: role == "assistant",
            created_at: created_at.into(),
            run_id: run_id.map(Into::into),
            turn_seq,
        }
    }

    fn push(
        id: &str,
        state: &str,
        error: Option<&str>,
        created_at: &str,
        message_id: Option<&str>,
    ) -> CcChatPlaceablePushInput {
        CcChatPlaceablePushInput {
            id: id.into(),
            state_raw: state.into(),
            error: error.map(Into::into),
            created_at: created_at.into(),
            run_id: Some("r1".into()),
            message_id: message_id.map(Into::into),
        }
    }

    #[test]
    fn anchors_linked_live_and_legacy_cards_to_their_turns() {
        let messages = vec![
            msg("m1", "user", "2026-11-15T10:00:00Z", None, None),
            msg(
                "m2",
                "assistant",
                "2026-11-15T10:00:05Z",
                Some("r1"),
                Some(1),
            ),
            msg(
                "m3",
                "assistant",
                "2026-11-15T10:01:00Z",
                Some("r1"),
                Some(1),
            ),
            msg("m4", "user", "2026-11-15T10:02:00Z", None, None),
            msg(
                "m5",
                "assistant",
                "2026-11-15T10:03:00Z",
                Some("r1"),
                Some(2),
            ),
            msg("m6", "user", "2026-11-15T10:04:00Z", None, None),
            msg("m7", "user", "2026-11-15T10:05:00Z", None, None),
        ];
        let requests = vec![
            push(
                "linked-t1",
                "pushed",
                None,
                "2026-11-15T10:00:40Z",
                Some("m3"),
            ),
            push(
                "linked-t2",
                "pending",
                None,
                "2026-11-15T10:02:30Z",
                Some("m5"),
            ),
            push(
                "declined-clean",
                "declined",
                None,
                "2026-11-15T10:00:30Z",
                Some("m3"),
            ),
            push(
                "declined-err",
                "declined",
                Some("Replaced"),
                "2026-11-15T10:00:30Z",
                Some("m5"),
            ),
            push("legacy-t1", "pushed", None, "2026-11-15T10:00:20Z", None),
            push(
                "legacy-between-users",
                "failed",
                None,
                "2026-11-15T10:04:30Z",
                None,
            ),
            push("legacy-first", "pushed", None, "2026-11-15T09:59:00Z", None),
            push(
                "live-staging",
                "staging",
                None,
                "2026-11-15T10:05:10Z",
                None,
            ),
            push(
                "older-window",
                "pushed",
                None,
                "2026-11-15T09:00:00Z",
                Some("m0"),
            ),
        ];
        let placed =
            cc_chat_push_placement_place(requests, messages, true, Some("r1".into()), true);

        let m3 = placed
            .by_message
            .iter()
            .find(|b| b.message_id == "m3")
            .unwrap();
        assert_eq!(m3.push_ids, vec!["linked-t1", "legacy-t1"]);
        let m5 = placed
            .by_message
            .iter()
            .find(|b| b.message_id == "m5")
            .unwrap();
        assert_eq!(m5.push_ids, vec!["linked-t2", "declined-err"]);
        let m6 = placed
            .after_message
            .iter()
            .find(|b| b.message_id == "m6")
            .unwrap();
        assert_eq!(m6.push_ids, vec!["legacy-between-users"]);
        assert_eq!(placed.leading, vec!["legacy-first"]);
        assert_eq!(placed.live, vec!["live-staging"]);
        assert!(placed.trailing.is_empty());
    }
}
