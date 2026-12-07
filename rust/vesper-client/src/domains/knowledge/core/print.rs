//! Knowledge page "Print or save as PDF" submenu, paper style metadata, and print path helpers.
//! Mirrors `macos/Sources/VesperCore/Native/Knowledge/KnowledgePrintLogic.swift`.

use crate::domains::knowledge::core::types::percent_encode_url_path_segment;
use serde::{Deserialize, Serialize};

pub const MENU_ITEM_ID: &str = "page.print";
pub const ASK_PERSONA_ITEM_ID: &str = "page.print.ask-persona";
const STYLE_PREFIX: &str = "page.print.style:";

const ALL_STYLES: &[&str] = &["clean", "editorial", "compact", "technical"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StyleMetaOutput {
    pub label: String,
    pub icon: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MenuItemWire {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub separator: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<MenuItemWire>>,
}

pub fn style_meta(style: &str) -> Option<StyleMetaOutput> {
    let (label, icon) = match style {
        "clean" => ("Clean", "artifacts"),
        "editorial" => ("Editorial", "wiki"),
        "compact" => ("Compact", "board"),
        "technical" => ("Technical", "code"),
        _ => return None,
    };
    Some(StyleMetaOutput {
        label: label.to_string(),
        icon: icon.to_string(),
    })
}

pub fn style_item_id(style: &str) -> String {
    format!("{STYLE_PREFIX}{style}")
}

pub fn style_from_menu_item_id(id: &str) -> Option<String> {
    let rest = id.strip_prefix(STYLE_PREFIX)?;
    if ALL_STYLES.contains(&rest) {
        Some(rest.to_string())
    } else {
        None
    }
}

pub fn menu_item() -> MenuItemWire {
    let mut children: Vec<MenuItemWire> = ALL_STYLES
        .iter()
        .filter_map(|&style| {
            let meta = style_meta(style)?;
            Some(MenuItemWire {
                id: style_item_id(style),
                label: Some(meta.label),
                icon: Some(meta.icon),
                separator: None,
                children: None,
            })
        })
        .collect();

    children.push(MenuItemWire {
        id: "page.print.sep".to_string(),
        label: None,
        icon: None,
        separator: Some(true),
        children: None,
    });
    children.push(MenuItemWire {
        id: ASK_PERSONA_ITEM_ID.to_string(),
        label: Some("Ask a Persona\u{2026}".to_string()),
        icon: Some("msg".to_string()),
        separator: None,
        children: None,
    });

    MenuItemWire {
        id: MENU_ITEM_ID.to_string(),
        label: Some("Print or save as PDF".to_string()),
        icon: Some("printer".to_string()),
        separator: None,
        children: Some(children),
    }
}

pub fn print_path(page_id: &str, style: &str) -> String {
    let id = percent_encode_url_path_segment(page_id);
    format!("/print/knowledge/{id}?style={style}")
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

#[derive(Debug, Deserialize)]
struct StyleInput {
    style: String,
}

#[derive(Debug, Deserialize)]
struct MenuItemIdInput {
    id: String,
}

#[derive(Debug, Deserialize)]
struct PrintPathInput {
    page_id: String,
    style: String,
}

#[derive(Debug, Deserialize)]
struct PersonaPromptInput {
    path: Option<String>,
    title: String,
}

#[derive(Debug, Serialize)]
struct StringOut {
    value: String,
}

#[derive(Debug, Serialize)]
struct OptStringOut {
    value: Option<String>,
}

pub fn handle(op: &str, input_json: &str) -> Option<String> {
    match op {
        "print.style_meta" => {
            let input: StyleInput = serde_json::from_str(input_json).ok()?;
            let meta = style_meta(&input.style)?;
            serde_json::to_string(&meta).ok()
        }
        "print.style_item_id" => {
            let input: StyleInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: style_item_id(&input.style),
            })
            .ok()
        }
        "print.style_from_menu_item_id" => {
            let input: MenuItemIdInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptStringOut {
                value: style_from_menu_item_id(&input.id),
            })
            .ok()
        }
        "print.menu_item" => serde_json::to_string(&menu_item()).ok(),
        "print.print_path" => {
            let input: PrintPathInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: print_path(&input.page_id, &input.style),
            })
            .ok()
        }
        "print.persona_pdf_prompt" => {
            let input: PersonaPromptInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: persona_pdf_prompt(input.path.as_deref(), &input.title),
            })
            .ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_menu_offers_every_paper_style_then_ask_persona() {
        let item = menu_item();
        assert_eq!(item.id, "page.print");
        assert_eq!(item.label.as_deref(), Some("Print or save as PDF"));
        let children = item.children.unwrap();
        let labels: Vec<&str> = children.iter().filter_map(|c| c.label.as_deref()).collect();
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
        assert_eq!(children.last().unwrap().id, ASK_PERSONA_ITEM_ID);
        assert!(children.iter().any(|c| c.separator == Some(true)));
    }

    #[test]
    fn test_style_round_trips_through_menu_item_id() {
        for &style in ALL_STYLES {
            assert_eq!(
                style_from_menu_item_id(&style_item_id(style)).as_deref(),
                Some(style)
            );
        }
        assert_eq!(style_from_menu_item_id(ASK_PERSONA_ITEM_ID), None);
        assert_eq!(style_from_menu_item_id("page.print.style:glossy"), None);
        assert_eq!(style_from_menu_item_id("page.delete"), None);
    }

    #[test]
    fn test_print_path_matches_web_print_route() {
        assert_eq!(
            print_path("01a1-page", "editorial"),
            "/print/knowledge/01a1-page?style=editorial"
        );
        assert_eq!(
            print_path("a/b c", "clean"),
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
