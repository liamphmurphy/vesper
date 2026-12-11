//! Portable mail compose, address list, attachment sizing, draft status, and attachment URL
//! helpers (`MailComposeAPI.swift`).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::date_util::{build_api_url, capitalize_words, percent_encode_path_segment};

/// Splits comma-, semicolon-, or newline-separated email addresses, trims whitespace,
/// drops empty items, and deduplicates case-insensitively while preserving order.
pub fn parse_address_list(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for token in raw.split([',', ';', '\r', '\n']) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen.insert(key) {
            result.push(trimmed.to_string());
        }
    }
    result
}

/// Formats an address array as a clean comma-separated list.
pub fn format_address_list(addrs: &[String]) -> String {
    addrs
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Prefixes a subject with `"Re: "` without duplicating an existing `"Re:"` prefix.
pub fn reply_subject(original: &str) -> String {
    let trimmed = original.trim();
    if trimmed.is_empty() {
        return "Re: ".to_string();
    }
    if trimmed.len() >= 3 && trimmed.is_char_boundary(3) && trimmed[..3].eq_ignore_ascii_case("re:")
    {
        let remainder = trimmed[3..].trim();
        if remainder.is_empty() {
            "Re: ".to_string()
        } else {
            format!("Re: {remainder}")
        }
    } else {
        format!("Re: {trimmed}")
    }
}

/// Formats an attachment byte count into a human-readable size label.
pub fn format_attachment_size(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".to_string();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if value < KB {
        return format!("{bytes} B");
    }
    if value < MB {
        return format!("{:.1} KB", value / KB);
    }
    if value < GB {
        return format!("{:.1} MB", value / MB);
    }
    format!("{:.2} GB", value / GB)
}

/// User-facing status label for a mail draft status string.
pub fn draft_status_label(status: &str) -> String {
    let trimmed = status.trim();
    match trimmed.to_lowercase().as_str() {
        "pending_approval" => "Pending Approval".to_string(),
        "saved_to_imap" => "Saved to IMAP".to_string(),
        "sent" => "Sent".to_string(),
        "rejected" => "Rejected".to_string(),
        _ => {
            if trimmed.is_empty() {
                "Unknown".to_string()
            } else {
                capitalize_words(&trimmed.replace('_', " "))
            }
        }
    }
}

/// Tone token (`"human"`, `"review"`, `"done"`, `"blocked"`, `"neutral"`) for a mail draft status.
pub fn draft_status_tone(status: &str) -> String {
    match status.trim().to_lowercase().as_str() {
        "pending_approval" => "human".to_string(),
        "saved_to_imap" => "review".to_string(),
        "sent" => "done".to_string(),
        "rejected" => "blocked".to_string(),
        _ => "neutral".to_string(),
    }
}

/// Direct download URL for an email attachment part.
pub fn attachment_download_url(base_url: &str, folder: &str, uid: i64, part_id: &str) -> String {
    let encoded_path = format!(
        "/api/v1/mail/messages/{}/{uid}/attachments/{}",
        percent_encode_path_segment(folder),
        percent_encode_path_segment(part_id),
    );
    build_api_url(base_url, &encoded_path)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextReq {
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddrsReq {
    addrs: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BytesReq {
    bytes: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentUrlReq {
    base_url: String,
    folder: String,
    uid: i64,
    part_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TextRes {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AddrsRes {
    addrs: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UrlRes {
    url: String,
}

#[uniffi::export]
pub fn pe_comp_parse_address_list(raw: String) -> Vec<String> {
    parse_address_list(&raw)
}

#[uniffi::export]
pub fn pe_comp_format_address_list(addrs: Vec<String>) -> String {
    format_address_list(&addrs)
}

#[uniffi::export]
pub fn pe_comp_reply_subject(original: String) -> String {
    reply_subject(&original)
}

#[uniffi::export]
pub fn pe_comp_format_attachment_size(bytes: i64) -> String {
    format_attachment_size(bytes)
}

#[uniffi::export]
pub fn pe_comp_draft_status_label(status: String) -> String {
    draft_status_label(&status)
}

#[uniffi::export]
pub fn pe_comp_draft_status_tone(status: String) -> String {
    draft_status_tone(&status)
}

#[uniffi::export]
pub fn pe_comp_attachment_download_url(
    base_url: String,
    folder: String,
    uid: i64,
    part_id: String,
) -> String {
    attachment_download_url(&base_url, &folder, uid, &part_id)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "compose.parse_address_list" => {
            let req: TextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let addrs = parse_address_list(&req.text);
            serde_json::to_string(&AddrsRes { addrs }).map_err(|e| e.to_string())
        }
        "compose.format_address_list" => {
            let req: AddrsReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = format_address_list(&req.addrs);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "compose.reply_subject" => {
            let req: TextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = reply_subject(&req.text);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "compose.format_attachment_size" => {
            let req: BytesReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = format_attachment_size(req.bytes);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "compose.draft_status_label" => {
            let req: TextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = draft_status_label(&req.text);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "compose.draft_status_tone" => {
            let req: TextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = draft_status_tone(&req.text);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "compose.attachment_download_url" => {
            let req: AttachmentUrlReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let url = attachment_download_url(&req.base_url, &req.folder, req.uid, &req.part_id);
            serde_json::to_string(&UrlRes { url }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown compose op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_list_parsing_and_formatting() {
        let parsed = parse_address_list(
            " Alice@Example.com, bob@example.com ; alice@example.com \n carol@example.com,  ",
        );
        assert_eq!(
            parsed,
            vec!["Alice@Example.com", "bob@example.com", "carol@example.com"]
        );
        assert!(parse_address_list("   , ; \n ").is_empty());
        assert_eq!(
            format_address_list(&[
                " alice@example.com ".to_string(),
                "".to_string(),
                "bob@example.com".to_string()
            ]),
            "alice@example.com, bob@example.com"
        );
    }

    #[test]
    fn reply_subject_handling() {
        assert_eq!(reply_subject("Quarterly Review"), "Re: Quarterly Review");
        assert_eq!(
            reply_subject("Re: Quarterly Review"),
            "Re: Quarterly Review"
        );
        assert_eq!(
            reply_subject("re:   Quarterly Review "),
            "Re: Quarterly Review"
        );
        assert_eq!(reply_subject("RE:Quarterly Review"), "Re: Quarterly Review");
        assert_eq!(reply_subject("   "), "Re: ");
        assert_eq!(reply_subject("Re:"), "Re: ");
    }

    #[test]
    fn attachment_size_formatting() {
        assert_eq!(format_attachment_size(-10), "0 B");
        assert_eq!(format_attachment_size(0), "0 B");
        assert_eq!(format_attachment_size(840), "840 B");
        assert_eq!(format_attachment_size(1024), "1.0 KB");
        assert_eq!(format_attachment_size(1536), "1.5 KB");
        assert_eq!(format_attachment_size(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_attachment_size(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn draft_status_labels_and_tones() {
        assert_eq!(draft_status_label("pending_approval"), "Pending Approval");
        assert_eq!(draft_status_tone("pending_approval"), "human");
        assert_eq!(draft_status_label("saved_to_imap"), "Saved to IMAP");
        assert_eq!(draft_status_tone("saved_to_imap"), "review");
        assert_eq!(draft_status_label("sent"), "Sent");
        assert_eq!(draft_status_tone("sent"), "done");
        assert_eq!(draft_status_label("rejected"), "Rejected");
        assert_eq!(draft_status_tone("rejected"), "blocked");
        assert_eq!(draft_status_label("custom_state"), "Custom State");
        assert_eq!(draft_status_tone("custom_state"), "neutral");
        assert_eq!(draft_status_label("  "), "Unknown");
    }

    #[test]
    fn attachment_download_url_escapes_segments() {
        assert_eq!(
            attachment_download_url("http://127.0.0.1:8080", "Low Priority", 42, "2.1"),
            "http://127.0.0.1:8080/api/v1/mail/messages/Low%20Priority/42/attachments/2.1"
        );
    }
}
