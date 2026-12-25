//! Knowledge page "Print or save as PDF" submenu, paper style metadata, and print path helpers.
//! Mirrors `macos/Sources/VesperCore/Native/Knowledge/KnowledgePrintLogic.swift`.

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

#[uniffi::export]
pub fn kn_print_style_meta(style: KnPrintStyle) -> KnPrintStyleMeta {
    style_meta(style)
}

#[uniffi::export]
pub fn kn_print_menu_item() -> KnPrintMenuItem {
    menu_item()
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
}
