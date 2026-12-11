//! Portable mail client helpers (`MailClientAPI.swift`): account/sender display names,
//! provider labels, folder ID resolution, follow-up labels/tones/overdue checks,
//! one-click unsubscribe detection, and RFC 3339 date formatting.

use serde::{Deserialize, Serialize};

use super::date_util::{capitalize_words, format_iso8601_utc, parse_rfc3339};

pub fn effective_display_name(display_name: &str, fallback_email: &str) -> String {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        fallback_email.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn provider_label(provider: &str) -> String {
    match provider.to_lowercase().as_str() {
        "icloud" => "iCloud".to_string(),
        "fastmail" => "Fastmail".to_string(),
        "gmail_oauth" => "Gmail".to_string(),
        "jmap" => "JMAP".to_string(),
        "imap" => "IMAP".to_string(),
        _ => {
            if provider.is_empty() {
                "IMAP".to_string()
            } else {
                provider.to_uppercase()
            }
        }
    }
}

pub fn folder_id(folder_id: Option<&str>, account_id: Option<&str>, name: &str) -> String {
    if let Some(fid) = folder_id
        && !fid.is_empty()
        && fid != "00000000-0000-0000-0000-000000000000"
    {
        return fid.to_string();
    }
    let acct = account_id.unwrap_or("default");
    format!("{acct}:{name}")
}

pub fn is_waiting_for(kind: &str) -> bool {
    kind.eq_ignore_ascii_case("waiting_for")
}

pub fn is_snooze(kind: &str) -> bool {
    kind.eq_ignore_ascii_case("snooze")
}

pub fn followup_kind_label(kind: &str) -> String {
    if is_waiting_for(kind) {
        "Waiting For".to_string()
    } else {
        "Snoozed".to_string()
    }
}

pub fn followup_status_label(status: &str, kind: &str) -> String {
    match status.to_lowercase().as_str() {
        "due" => "Due Now".to_string(),
        "active" => {
            if is_waiting_for(kind) {
                "Waiting".to_string()
            } else {
                "Snoozed".to_string()
            }
        }
        "replied" => "Replied".to_string(),
        "dismissed" => "Dismissed".to_string(),
        _ => capitalize_words(status),
    }
}

pub fn followup_status_tone(status: &str, kind: &str) -> String {
    match status.to_lowercase().as_str() {
        "due" => "blocked".to_string(),
        "active" => {
            if is_waiting_for(kind) {
                "human".to_string()
            } else {
                "review".to_string()
            }
        }
        "replied" => "done".to_string(),
        _ => "neutral".to_string(),
    }
}

pub fn followup_is_overdue(status: &str, due_at: &str, now_epoch_secs: f64) -> bool {
    let st = status.to_lowercase();
    if st == "due" {
        return true;
    }
    if st != "active" {
        return false;
    }
    parse_rfc3339(due_at).is_some_and(|due| due <= now_epoch_secs)
}

pub fn sender_display_name(from_name: &str, from_email: &str) -> String {
    let trimmed = from_name.trim();
    if !trimmed.is_empty() {
        trimmed.to_string()
    } else if !from_email.is_empty() {
        from_email.to_string()
    } else {
        "Unknown sender".to_string()
    }
}

pub fn has_one_click_unsubscribe(url: &str, post_header: &str) -> bool {
    !url.is_empty()
        && post_header
            .to_lowercase()
            .contains("list-unsubscribe=one-click")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffectiveDisplayNameReq {
    display_name: String,
    fallback_email: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderReq {
    provider: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FolderIdReq {
    folder_id: Option<String>,
    account_id: Option<String>,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FollowupStatusReq {
    status: String,
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FollowupKindReq {
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FollowupOverdueReq {
    status: String,
    due_at: String,
    now_epoch_secs: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SenderDisplayReq {
    from_name: String,
    from_email: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnsubscribeReq {
    url: String,
    post_header: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IsoReq {
    epoch_secs: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TextRes {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoolRes {
    value: bool,
}

#[uniffi::export]
pub fn pe_mail_effective_display_name(display_name: String, fallback_email: String) -> String {
    effective_display_name(&display_name, &fallback_email)
}

#[uniffi::export]
pub fn pe_mail_provider_label(provider: String) -> String {
    provider_label(&provider)
}

#[uniffi::export]
pub fn pe_mail_folder_id(
    folder_id: Option<String>,
    account_id: Option<String>,
    name: String,
) -> String {
    self::folder_id(folder_id.as_deref(), account_id.as_deref(), &name)
}

#[uniffi::export]
pub fn pe_mail_followup_kind_label(kind: String) -> String {
    followup_kind_label(&kind)
}

#[uniffi::export]
pub fn pe_mail_followup_status_label(status: String, kind: String) -> String {
    followup_status_label(&status, &kind)
}

#[uniffi::export]
pub fn pe_mail_followup_status_tone(status: String, kind: String) -> String {
    followup_status_tone(&status, &kind)
}

#[uniffi::export]
pub fn pe_mail_followup_is_overdue(status: String, due_at: String, now_epoch_secs: f64) -> bool {
    let safe_now = if now_epoch_secs.is_finite() {
        now_epoch_secs
    } else {
        0.0
    };
    followup_is_overdue(&status, &due_at, safe_now)
}

#[uniffi::export]
pub fn pe_mail_sender_display_name(from_name: String, from_email: String) -> String {
    sender_display_name(&from_name, &from_email)
}

#[uniffi::export]
pub fn pe_mail_has_one_click_unsubscribe(url: String, post_header: String) -> bool {
    has_one_click_unsubscribe(&url, &post_header)
}

#[uniffi::export]
pub fn pe_mail_iso8601_string(epoch_secs: i64) -> String {
    format_iso8601_utc(epoch_secs)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "mail.effective_display_name" => {
            let req: EffectiveDisplayNameReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = effective_display_name(&req.display_name, &req.fallback_email);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "mail.provider_label" => {
            let req: ProviderReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = provider_label(&req.provider);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "mail.folder_id" => {
            let req: FolderIdReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = folder_id(
                req.folder_id.as_deref(),
                req.account_id.as_deref(),
                &req.name,
            );
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "mail.followup_kind_label" => {
            let req: FollowupKindReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = followup_kind_label(&req.kind);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "mail.followup_status_label" => {
            let req: FollowupStatusReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = followup_status_label(&req.status, &req.kind);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "mail.followup_status_tone" => {
            let req: FollowupStatusReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = followup_status_tone(&req.status, &req.kind);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "mail.followup_is_overdue" => {
            let req: FollowupOverdueReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let value = followup_is_overdue(&req.status, &req.due_at, req.now_epoch_secs);
            serde_json::to_string(&BoolRes { value }).map_err(|e| e.to_string())
        }
        "mail.sender_display_name" => {
            let req: SenderDisplayReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = sender_display_name(&req.from_name, &req.from_email);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "mail.has_one_click_unsubscribe" => {
            let req: UnsubscribeReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let value = has_one_click_unsubscribe(&req.url, &req.post_header);
            serde_json::to_string(&BoolRes { value }).map_err(|e| e.to_string())
        }
        "mail.iso8601_string" => {
            let req: IsoReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = format_iso8601_utc(req.epoch_secs);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown mail op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_and_sender_helpers() {
        assert_eq!(
            effective_display_name("  Personal  ", "me@icloud.com"),
            "Personal"
        );
        assert_eq!(
            effective_display_name("   ", "me@icloud.com"),
            "me@icloud.com"
        );
        assert_eq!(provider_label("icloud"), "iCloud");
        assert_eq!(provider_label("gmail_oauth"), "Gmail");
        assert_eq!(provider_label("fastmail"), "Fastmail");
        assert_eq!(provider_label("jmap"), "JMAP");
        assert_eq!(provider_label("imap"), "IMAP");
        assert_eq!(provider_label(""), "IMAP");
        assert_eq!(provider_label("proton"), "PROTON");

        assert_eq!(
            sender_display_name("Alice Smith", "alice@example.com"),
            "Alice Smith"
        );
        assert_eq!(
            sender_display_name("  ", "alice@example.com"),
            "alice@example.com"
        );
        assert_eq!(sender_display_name("", ""), "Unknown sender");
    }

    #[test]
    fn folder_id_and_unsubscribe() {
        assert_eq!(folder_id(Some("f-1"), Some("a-1"), "INBOX"), "f-1");
        assert_eq!(
            folder_id(
                Some("00000000-0000-0000-0000-000000000000"),
                Some("a-1"),
                "INBOX"
            ),
            "a-1:INBOX"
        );
        assert_eq!(folder_id(None, None, "Sent"), "default:Sent");

        assert!(has_one_click_unsubscribe(
            "https://lists.example.com/unsub/1",
            "List-Unsubscribe=One-Click"
        ));
        assert!(!has_one_click_unsubscribe("", "List-Unsubscribe=One-Click"));
        assert!(!has_one_click_unsubscribe("https://example.com", ""));
    }

    #[test]
    fn followup_labels_tones_and_overdue() {
        assert!(is_waiting_for("waiting_for"));
        assert!(is_snooze("snooze"));
        assert_eq!(followup_kind_label("waiting_for"), "Waiting For");
        assert_eq!(followup_kind_label("snooze"), "Snoozed");

        assert_eq!(followup_status_label("due", "waiting_for"), "Due Now");
        assert_eq!(followup_status_label("active", "waiting_for"), "Waiting");
        assert_eq!(followup_status_label("active", "snooze"), "Snoozed");
        assert_eq!(followup_status_label("replied", "waiting_for"), "Replied");
        assert_eq!(followup_status_label("dismissed", "snooze"), "Dismissed");

        assert_eq!(followup_status_tone("due", "waiting_for"), "blocked");
        assert_eq!(followup_status_tone("active", "waiting_for"), "human");
        assert_eq!(followup_status_tone("active", "snooze"), "review");
        assert_eq!(followup_status_tone("replied", "waiting_for"), "done");
        assert_eq!(followup_status_tone("dismissed", "waiting_for"), "neutral");

        let due_epoch = parse_rfc3339("2026-11-29T09:00:00Z").unwrap();
        assert!(followup_is_overdue("due", "", due_epoch - 3600.0));
        assert!(followup_is_overdue(
            "active",
            "2026-11-29T09:00:00Z",
            due_epoch + 60.0
        ));
        assert!(!followup_is_overdue(
            "active",
            "2026-11-29T09:00:00Z",
            due_epoch - 60.0
        ));
        assert!(!followup_is_overdue(
            "replied",
            "2026-11-29T09:00:00Z",
            due_epoch + 60.0
        ));
    }
}
