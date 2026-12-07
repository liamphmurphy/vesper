//! `handout`: an in-world document the characters could hold (`ChatHandoutSpec`).

use super::json::{self, text};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbHandout {
    pub title: Option<String>,
    pub style: RbHandoutStyle,
    pub heading: Option<String>,
    pub subheading: Option<String>,
    pub body: String,
    pub signature: Option<String>,
    pub footer: Option<String>,
    pub reward: Option<String>,
    /// A Library (or chat attachment) id.
    pub image: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbHandoutStyle {
    Parchment,
    Letter,
    Wanted,
    Newspaper,
    Shard,
    Note,
    Telegram,
}

/// Parses a `handout` fence body (JSON).
#[uniffi::export]
pub fn parse_rb_handout(source: String) -> Result<RbHandout, RbError> {
    let obj = json::object(&source, "handout")?;
    let Some(body) = json::string(&obj, &["body", "text"]) else {
        return Err(RbError::invalid("A handout needs a body."));
    };
    let style = match json::string(&obj, &["style"])
        .map(|s| s.to_lowercase())
        .as_deref()
    {
        Some("letter") => RbHandoutStyle::Letter,
        Some("wanted") => RbHandoutStyle::Wanted,
        Some("newspaper") => RbHandoutStyle::Newspaper,
        Some("shard") => RbHandoutStyle::Shard,
        Some("note") => RbHandoutStyle::Note,
        Some("telegram") => RbHandoutStyle::Telegram,
        _ => RbHandoutStyle::Parchment,
    };
    Ok(RbHandout {
        title: json::string(&obj, &["title"]),
        style,
        heading: json::string(&obj, &["heading"]),
        subheading: json::string(&obj, &["subheading"]),
        body,
        signature: json::string(&obj, &["signature"]),
        footer: json::string(&obj, &["footer"]),
        reward: text(obj.get("reward"), false),
        image: json::string(&obj, &["image"]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> RbHandout {
        parse_rb_handout(src.to_string()).expect("parses")
    }

    #[test]
    fn example_parses() {
        let spec = parse(
            r#"{"title":"Courier's letter","style":"letter","heading":"To the Warden of the Ford","body":"The lanterns went out at the second bell, and none of the watch remembers lighting them again.\n\nSend no one after dark.","signature":"— V."}"#,
        );
        assert_eq!(spec.title.as_deref(), Some("Courier's letter"));
        assert_eq!(spec.style, RbHandoutStyle::Letter);
        assert_eq!(spec.heading.as_deref(), Some("To the Warden of the Ford"));
        assert_eq!(spec.signature.as_deref(), Some("— V."));
        assert!(spec.body.contains("\n\nSend no one after dark."));
        assert_eq!(spec.reward, None);
    }

    #[test]
    fn loose_fields() {
        assert_eq!(
            parse(r#"{"body":"Hi","style":"hologram"}"#).style,
            RbHandoutStyle::Parchment
        );
        assert_eq!(
            parse(r#"{"text":"Hi","style":" WANTED "}"#).style,
            RbHandoutStyle::Wanted
        );
        assert_eq!(
            parse(r#"{"body":"Wanted","style":"wanted","reward":500}"#)
                .reward
                .as_deref(),
            Some("500")
        );
        assert_eq!(parse(r#"{"body":"  ","text":"Fallback"}"#).body, "Fallback");
    }

    #[test]
    fn needs_a_body() {
        let err = parse_rb_handout(r#"{"style":"letter","heading":"Hi"}"#.into()).unwrap_err();
        assert_eq!(err.to_string(), "A handout needs a body.");
    }
}
