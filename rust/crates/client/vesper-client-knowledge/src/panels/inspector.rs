//! Right-rail Knowledge Inspector logic: markdown heading extraction with UTF-16 offsets,
//! word/char/reading-time stats, outline section builders, screen labels, and tab model builder.

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlOutlineRow {
    pub id: String,
    pub title: String,
    pub trailing: String,
}

pub fn screen_label(kind: &str, start_kind: Option<&str>, folder: Option<&str>) -> String {
    match kind {
        "home" => "Home".to_string(),
        "graph" => "Graph".to_string(),
        "connect" => "Connect".to_string(),
        "search" => "Search".to_string(),
        "start" => match start_kind.unwrap_or("document") {
            "sheet" => "Sheets".to_string(),
            "deck" => "Decks".to_string(),
            "design" => "Designs".to_string(),
            _ => "Documents".to_string(),
        },
        "page" => "Page".to_string(),
        "base" => "Base".to_string(),
        "folderBase" => {
            let f = folder.unwrap_or("");
            if f.is_empty() {
                "Base".to_string()
            } else {
                format!("{f} Base")
            }
        }
        "legacyWiki" => "Wiki".to_string(),
        "attachment" => "Attachment".to_string(),
        _ => "Home".to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlInspectorTabSpec {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub unread: Option<bool>,
}
