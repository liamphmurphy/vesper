//! Drag-and-drop file classification, multipart encoding, and send-files requests (`Model/Drop.swift`).

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::common::{ShBrApiCall, ShBrError, is_uuid};

pub const MAX_ATTACHMENT_BYTES: i64 = 25 * 1024 * 1024;
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrDroppedFile {
    pub path: String,
    pub size: i64,
    pub is_file: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrAcceptedFile {
    pub path: String,
    pub name: String,
    pub size: i64,
    pub mime: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrRejectedFile {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrClassifyDropResult {
    pub accepted: Vec<ShBrAcceptedFile>,
    pub rejected: Vec<ShBrRejectedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrMultipartBody {
    pub body: Vec<u8>,
    pub content_type: String,
}

fn mime_for_extension(ext: &str) -> Option<&'static str> {
    match ext {
        "pdf" => Some("application/pdf"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "txt" => Some("text/plain"),
        "md" | "markdown" => Some("text/markdown"),
        "csv" => Some("text/csv"),
        "json" => Some("application/json"),
        "zip" => Some("application/zip"),
        _ => None,
    }
}

fn last_path_component(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.is_empty() {
            String::new()
        } else {
            "/".to_string()
        };
    }
    match trimmed.rfind('/') {
        Some(idx) => trimmed[idx + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

fn path_extension_lower(name: &str) -> Option<String> {
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    Some(name[dot + 1..].to_ascii_lowercase())
}

#[uniffi::export]
pub fn sh_br_drop_classify_files(files: Vec<ShBrDroppedFile>) -> ShBrClassifyDropResult {
    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    let mut seen = HashSet::new();

    for f in files {
        let name = last_path_component(&f.path);
        if !seen.insert(f.path.clone()) {
            continue;
        }
        if !f.is_file {
            rejected.push(ShBrRejectedFile {
                name,
                reason: "Folders can't be attached; zip it first.".to_string(),
            });
            continue;
        }
        let mime = path_extension_lower(&name).and_then(|e| mime_for_extension(&e));
        let Some(mime) = mime else {
            rejected.push(ShBrRejectedFile {
                name,
                reason: "Unsupported type (PDF, images, text, Markdown, CSV, JSON or zip)."
                    .to_string(),
            });
            continue;
        };
        if f.size <= 0 {
            rejected.push(ShBrRejectedFile {
                name,
                reason: "The file is empty.".to_string(),
            });
            continue;
        }
        if f.size > MAX_ATTACHMENT_BYTES {
            rejected.push(ShBrRejectedFile {
                name,
                reason: "Over the 25 MB limit.".to_string(),
            });
            continue;
        }
        if accepted.len() >= MAX_ATTACHMENTS_PER_MESSAGE {
            rejected.push(ShBrRejectedFile {
                name,
                reason: format!("A message takes at most {MAX_ATTACHMENTS_PER_MESSAGE} files."),
            });
            continue;
        }
        accepted.push(ShBrAcceptedFile {
            path: f.path,
            name,
            size: f.size,
            mime: mime.to_string(),
        });
    }

    ShBrClassifyDropResult { accepted, rejected }
}

#[uniffi::export]
pub fn sh_br_drop_safe_multipart_filename(name: String) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            let v = c as u32;
            if v <= 0x1f || v == 0x7f || c == '"' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .take(200)
        .collect();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

#[uniffi::export]
pub fn sh_br_drop_build_multipart_body(
    file_name: String,
    mime: String,
    data: Vec<u8>,
    boundary: String,
) -> ShBrMultipartBody {
    let safe_name = sh_br_drop_safe_multipart_filename(file_name);
    let header = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe_name}\"\r\nContent-Type: {mime}\r\n\r\n"
    );
    let footer = format!("\r\n--{boundary}--\r\n");
    let mut body = Vec::with_capacity(header.len() + data.len() + footer.len());
    body.extend_from_slice(header.as_bytes());
    body.extend_from_slice(&data);
    body.extend_from_slice(footer.as_bytes());
    ShBrMultipartBody {
        body,
        content_type: format!("multipart/form-data; boundary={boundary}"),
    }
}

#[uniffi::export]
pub fn sh_br_drop_build_send_files_request(
    target: String,
    persona_id: Option<String>,
    message: Option<String>,
    attachment_ids: Vec<String>,
) -> Result<ShBrApiCall, ShBrError> {
    let valid_ids: Vec<String> = attachment_ids
        .iter()
        .filter(|id| is_uuid(id))
        .cloned()
        .collect();
    if valid_ids.is_empty() || valid_ids.len() != attachment_ids.len() {
        return Err(ShBrError::Validation {
            message: "No files were uploaded.".to_string(),
        });
    }
    if valid_ids.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(ShBrError::Validation {
            message: "Too many files for one message.".to_string(),
        });
    }
    let names = if valid_ids.len() == 1 {
        "this file"
    } else {
        "these files"
    };
    let typed = message.as_deref().unwrap_or("").trim();
    let text = if typed.is_empty() {
        format!("Here's {names}.")
    } else {
        typed.to_string()
    };
    let msg_obj = serde_json::json!({
        "body": text,
        "attachment_ids": valid_ids,
    });
    if target == "new" {
        let persona = persona_id.as_deref().unwrap_or("").trim();
        if !persona.is_empty() && !is_uuid(persona) {
            return Err(ShBrError::Validation {
                message: "Pick a persona from the list.".to_string(),
            });
        }
        let mut body = Map::new();
        body.insert("message".to_string(), msg_obj);
        if !persona.is_empty() {
            body.insert("persona_id".to_string(), Value::String(persona.to_string()));
        }
        return Ok(ShBrApiCall {
            method: "POST".to_string(),
            path: "/api/v1/chats".to_string(),
            body_json: Value::Object(body).to_string(),
        });
    }
    if !is_uuid(&target) {
        return Err(ShBrError::Validation {
            message: "Pick a chat from the list.".to_string(),
        });
    }
    Ok(ShBrApiCall {
        method: "POST".to_string(),
        path: format!("/api/v1/chats/{target}/messages"),
        body_json: msg_obj.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID1: &str = "0f9a3c1e-2b4d-4e6f-8a1b-3c5d7e9f1a2b";

    #[test]
    fn classify_multipart_and_send_files() {
        let res = sh_br_drop_classify_files(vec![
            ShBrDroppedFile {
                path: "/u/a.PDF".into(),
                size: 10,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/b.png".into(),
                size: 10,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/a.PDF".into(),
                size: 10,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/folder".into(),
                size: 0,
                is_file: false,
            },
            ShBrDroppedFile {
                path: "/u/c.exe".into(),
                size: 10,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/empty.txt".into(),
                size: 0,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/huge.zip".into(),
                size: MAX_ATTACHMENT_BYTES + 1,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/c.md".into(),
                size: 1,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/d.csv".into(),
                size: 1,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/e.json".into(),
                size: 1,
                is_file: true,
            },
            ShBrDroppedFile {
                path: "/u/f.txt".into(),
                size: 1,
                is_file: true,
            },
        ]);
        assert_eq!(res.accepted.len(), 5);
        assert_eq!(res.accepted[0].mime, "application/pdf");
        assert_eq!(res.rejected.len(), 5);
        assert!(res.rejected.last().unwrap().reason.contains("at most 5"));

        let mp = sh_br_drop_build_multipart_body(
            "we\"ird\r\nname.txt".into(),
            "text/plain".into(),
            b"hello".to_vec(),
            "BOUNDARY".into(),
        );
        assert_eq!(mp.content_type, "multipart/form-data; boundary=BOUNDARY");
        assert_eq!(
            String::from_utf8(mp.body).unwrap(),
            "--BOUNDARY\r\nContent-Disposition: form-data; name=\"file\"; filename=\"we_ird__name.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--BOUNDARY--\r\n"
        );
        assert_eq!(sh_br_drop_safe_multipart_filename(String::new()), "file");

        let req = sh_br_drop_build_send_files_request(
            "new".into(),
            None,
            Some(String::new()),
            vec![UUID1.into()],
        )
        .unwrap();
        assert_eq!(req.path, "/api/v1/chats");
        assert!(req.body_json.contains("Here's this file."));
        assert!(
            sh_br_drop_build_send_files_request("../x".into(), None, None, vec![UUID1.into()])
                .is_err()
        );
    }
}
