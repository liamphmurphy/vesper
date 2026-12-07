//! Shared internal types and utility helpers for `domains/knowledge/core`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;

// MARK: - String & Comparison Utilities

/// Natural case-insensitive comparison mirroring Foundation's `localizedStandardCompare`.
/// Compares embedded ASCII digit runs numerically and non-digit runs case-insensitively,
/// falling back to a case-sensitive tie-breaker when case-folded forms are equal.
pub fn natural_standard_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();

    while ai.peek().is_some() || bi.peek().is_some() {
        match (ai.peek(), bi.peek()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(&ac), Some(&bc)) => {
                if ac.is_ascii_digit() && bc.is_ascii_digit() {
                    let mut an = String::new();
                    while let Some(&c) = ai.peek() {
                        if c.is_ascii_digit() {
                            an.push(c);
                            ai.next();
                        } else {
                            break;
                        }
                    }
                    let mut bn = String::new();
                    while let Some(&c) = bi.peek() {
                        if c.is_ascii_digit() {
                            bn.push(c);
                            bi.next();
                        } else {
                            break;
                        }
                    }
                    let a_trimmed = an.trim_start_matches('0');
                    let b_trimmed = bn.trim_start_matches('0');
                    let ord = a_trimmed
                        .len()
                        .cmp(&b_trimmed.len())
                        .then_with(|| a_trimmed.cmp(b_trimmed))
                        .then_with(|| an.len().cmp(&bn.len()));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                } else {
                    ai.next();
                    bi.next();
                    let al = ac.to_lowercase().to_string();
                    let bl = bc.to_lowercase().to_string();
                    let ord = al.cmp(&bl);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
            }
        }
    }

    a.cmp(b)
}

/// Folds common Latin diacritics and strips combining marks, lowercasing the result.
/// Mirrors Foundation's `.caseInsensitive` + `.diacriticInsensitive` search matching.
pub fn fold_diacritics_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        // Strip Unicode Combining Diacritical Marks block (U+0300..=U+036F).
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        for lc in ch.to_lowercase() {
            let mapped = match lc {
                'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
                'ć' | 'ĉ' | 'ċ' | 'č' | 'ç' => 'c',
                'ď' | 'đ' => 'd',
                'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
                'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
                'ĥ' | 'ħ' => 'h',
                'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
                'ĵ' => 'j',
                'ķ' => 'k',
                'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
                'ń' | 'ņ' | 'ň' | 'ñ' => 'n',
                'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
                'ŕ' | 'ŗ' | 'ř' => 'r',
                'ś' | 'ŝ' | 'ş' | 'š' => 's',
                'ţ' | 'ť' | 'ŧ' => 't',
                'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
                'ŵ' => 'w',
                'ý' | 'ÿ' | 'ŷ' => 'y',
                'ź' | 'ż' | 'ž' => 'z',
                other => other,
            };
            out.push(mapped);
        }
    }
    out
}

pub fn contains_folded(haystack: &str, needle_folded: &str) -> bool {
    fold_diacritics_lower(haystack).contains(needle_folded)
}

/// RFC 3986 unreserved percent encoding (`A-Za-z0-9-._~`), matching `APIPath.escape` & `APIQuery.encode`.
pub fn percent_encode_unreserved(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

/// Percent encoding matching Swift's `.urlPathAllowed.subtracting(["/"])`.
pub fn percent_encode_url_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let allowed = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            );
        if allowed {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

/// Encodes `(name, value)` query pairs using RFC 3986 unreserved encoding.
pub fn encode_query_items(items: &[(String, String)]) -> String {
    items
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                percent_encode_unreserved(k),
                percent_encode_unreserved(v)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// Normalizes a folder path by splitting on `/` and dropping empty segments.
pub fn normalize_folder_path(path: &str) -> String {
    path.split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

// MARK: - Shared Domain DTOs

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueryItemDto {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgePageRowDto {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_private")]
    pub audience: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub properties: BTreeMap<String, Value>,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub unresolved: i64,
    #[serde(default)]
    pub word_count: i64,
    #[serde(default = "default_document")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet_workbook_id: Option<String>,
}

fn default_private() -> String {
    "private".to_string()
}

fn default_document() -> String {
    "document".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeAttachmentUsageDto {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeAttachmentDto {
    pub id: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub ref_str: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size_bytes: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub usage_count: i64,
    #[serde(default)]
    pub used_in: Vec<KnowledgeAttachmentUsageDto>,
    #[serde(default = "default_true")]
    pub is_owner: bool,
}

fn default_true() -> bool {
    true
}

/// Wire-compatible `KnowledgeAttachment` with `"ref"` JSON key (matches Swift `CodingKeys`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeAttachmentWire {
    pub id: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(rename = "ref", default)]
    pub ref_val: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size_bytes: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub usage_count: i64,
    #[serde(default)]
    pub used_in: Vec<KnowledgeAttachmentUsageDto>,
    #[serde(default = "default_true")]
    pub is_owner: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeEmbedWire {
    #[serde(rename = "ref")]
    pub ref_val: String,
    #[serde(default = "default_unresolved")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default)]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<BTreeMap<String, Value>>,
}

fn default_unresolved() -> String {
    "unresolved".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgePageInputWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_md: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeNetworkNodeWire {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_private")]
    pub audience: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeNetworkLinkWire {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeNetworkWire {
    #[serde(default)]
    pub nodes: Vec<KnowledgeNetworkNodeWire>,
    #[serde(default)]
    pub links: Vec<KnowledgeNetworkLinkWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeVaultEntryWire {
    pub source: String,
    pub path: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeImportResultWire {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeVaultPlanWire {
    #[serde(default)]
    pub entries: Vec<KnowledgeVaultEntryWire>,
    #[serde(default)]
    pub notes: i64,
    #[serde(default)]
    pub attachments: i64,
    #[serde(default)]
    pub resolved: i64,
    #[serde(default)]
    pub unresolved: Vec<String>,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeImportJobWire {
    pub id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<KnowledgeVaultPlanWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<Vec<KnowledgeImportResultWire>>,
    #[serde(default)]
    pub files_done: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}
