//! Knowledge page "Print or save as PDF" submenu, paper style metadata, and print path helpers.
//! Mirrors `macos/Sources/VesperCore/Native/Knowledge/KnowledgePrintLogic.swift`.

use crate::domains::knowledge::core::types::percent_encode_url_path_segment;

pub const MENU_ITEM_ID: &str = "page.print";
pub const ASK_PERSONA_ITEM_ID: &str = "page.print.ask-persona";
const STYLE_PREFIX: &str = "page.print.style:";

const ALL_STYLES: &[KnPrintStyle] = &[
    KnPrintStyle::Clean,
    KnPrintStyle::Editorial,
    KnPrintStyle::Compact,
    KnPrintStyle::Technical,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KnPrintStyle {
    Clean,
    Editorial,
    Compact,
    Technical,
}

impl KnPrintStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Editorial => "editorial",
            Self::Compact => "compact",
            Self::Technical => "technical",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "clean" => Some(Self::Clean),
            "editorial" => Some(Self::Editorial),
            "compact" => Some(Self::Compact),
            "technical" => Some(Self::Technical),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPrintStyleMeta {
    pub label: String,
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPrintMenuChild {
    pub id: String,
    pub label: Option<String>,
    pub icon: Option<String>,
    pub separator: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnPrintMenuItem {
    pub id: String,
    pub label: Option<String>,
    pub icon: Option<String>,
    pub children: Vec<KnPrintMenuChild>,
}

pub fn style_meta(style: KnPrintStyle) -> KnPrintStyleMeta {
    let (label, icon) = match style {
        KnPrintStyle::Clean => ("Clean", "artifacts"),
        KnPrintStyle::Editorial => ("Editorial", "wiki"),
        KnPrintStyle::Compact => ("Compact", "board"),
        KnPrintStyle::Technical => ("Technical", "code"),
    };
    KnPrintStyleMeta {
        label: label.to_string(),
        icon: icon.to_string(),
    }
}

pub fn style_item_id(style: KnPrintStyle) -> String {
    format!("{STYLE_PREFIX}{}", style.as_str())
}

pub fn style_from_menu_item_id(id: &str) -> Option<KnPrintStyle> {
    let rest = id.strip_prefix(STYLE_PREFIX)?;
    KnPrintStyle::parse(rest)
}

pub fn menu_item() -> KnPrintMenuItem {
    let mut children: Vec<KnPrintMenuChild> = ALL_STYLES
        .iter()
        .map(|&style| {
            let meta = style_meta(style);
            KnPrintMenuChild {
                id: style_item_id(style),
                label: Some(meta.label),
                icon: Some(meta.icon),
                separator: None,
            }
        })
        .collect();

    children.push(KnPrintMenuChild {
        id: "page.print.sep".to_string(),
        label: None,
        icon: None,
        separator: Some(true),
    });
    children.push(KnPrintMenuChild {
        id: ASK_PERSONA_ITEM_ID.to_string(),
        label: Some("Ask a Persona\u{2026}".to_string()),
        icon: Some("msg".to_string()),
        separator: None,
    });

    KnPrintMenuItem {
        id: MENU_ITEM_ID.to_string(),
        label: Some("Print or save as PDF".to_string()),
        icon: Some("printer".to_string()),
        children,
    }
}

pub fn print_path(page_id: &str, style: KnPrintStyle) -> String {
    let id = percent_encode_url_path_segment(page_id);
    format!("/print/knowledge/{id}?style={}", style.as_str())
}

pub fn persona_pdf_prompt(path: Option<&str>, title: &str) -> String {
    let trimmed_path = path.map(str::trim).unwrap_or("");
    let trimmed_title = title.trim();
    let target = if !trimmed_path.is_empty() {
        trimmed_path
    } else if !trimmed_title.is_empty() {
        trimmed_title
    } else {
        "Untitled"
    };
    format!("Export [[{target}]] as a polished, print-ready PDF using render_pdf. ")
}

#[uniffi::export]
pub fn kn_print_style_meta(style: KnPrintStyle) -> KnPrintStyleMeta {
    style_meta(style)
}

#[uniffi::export]
pub fn kn_print_style_item_id(style: KnPrintStyle) -> String {
    style_item_id(style)
}

#[uniffi::export]
pub fn kn_print_style_from_menu_item_id(id: String) -> Option<KnPrintStyle> {
    style_from_menu_item_id(&id)
}

#[uniffi::export]
pub fn kn_print_menu_item() -> KnPrintMenuItem {
    menu_item()
}

#[uniffi::export]
pub fn kn_print_path(page_id: String, style: KnPrintStyle) -> String {
    print_path(&page_id, style)
}

#[uniffi::export]
pub fn kn_print_persona_pdf_prompt(path: Option<String>, title: String) -> String {
    persona_pdf_prompt(path.as_deref(), &title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_menu_offers_every_paper_style_then_ask_persona() {
        let item = menu_item();
        assert_eq!(item.id, "page.print");
        assert_eq!(item.label.as_deref(), Some("Print or save as PDF"));
        let labels: Vec<&str> = item
            .children
            .iter()
            .filter_map(|c| c.label.as_deref())
            .collect();
        assert_eq!(
            labels,
            vec![
                "Clean",
                "Editorial",
                "Compact",
                "Technical",
                "Ask a Persona\u{2026}"
            ]
        );
        assert_eq!(item.children.last().unwrap().id, ASK_PERSONA_ITEM_ID);
        assert!(item.children.iter().any(|c| c.separator == Some(true)));
    }

    #[test]
    fn test_style_round_trips_through_menu_item_id() {
        for &style in ALL_STYLES {
            assert_eq!(style_from_menu_item_id(&style_item_id(style)), Some(style));
        }
        assert_eq!(style_from_menu_item_id(ASK_PERSONA_ITEM_ID), None);
        assert_eq!(style_from_menu_item_id("page.print.style:glossy"), None);
        assert_eq!(style_from_menu_item_id("page.delete"), None);
    }

    #[test]
    fn test_print_path_matches_web_print_route() {
        assert_eq!(
            print_path("01a1-page", KnPrintStyle::Editorial),
            "/print/knowledge/01a1-page?style=editorial"
        );
        assert_eq!(
            print_path("a/b c", KnPrintStyle::Clean),
            "/print/knowledge/a%2Fb%20c?style=clean"
        );
    }

    #[test]
    fn test_persona_prompt_links_page_by_path_then_title() {
        assert_eq!(
            persona_pdf_prompt(Some(" Notes/Plan "), "Plan"),
            "Export [[Notes/Plan]] as a polished, print-ready PDF using render_pdf. "
        );
        assert_eq!(
            persona_pdf_prompt(Some(""), "Plan"),
            "Export [[Plan]] as a polished, print-ready PDF using render_pdf. "
        );
        assert_eq!(
            persona_pdf_prompt(None, "  "),
            "Export [[Untitled]] as a polished, print-ready PDF using render_pdf. "
        );
    }
}
