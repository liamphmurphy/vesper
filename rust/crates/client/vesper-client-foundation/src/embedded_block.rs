//! Portable EmbeddedBlockKind classification and SHA-256 cache-key hashing.

use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EmBlockKind {
    Math,
    Mermaid,
    SvgImage,
    SvgSteps,
    App,
    Mockup,
}

#[uniffi::export]
pub fn em_block_classify(info: Option<String>) -> Option<EmBlockKind> {
    let raw = info.unwrap_or_default();
    let word = raw.split_whitespace().next()?.to_ascii_lowercase();
    match word.as_str() {
        "math" => Some(EmBlockKind::Math),
        "mermaid" => Some(EmBlockKind::Mermaid),
        "svg-image" => Some(EmBlockKind::SvgImage),
        "svg-steps" => Some(EmBlockKind::SvgSteps),
        "app" | "html-app" => Some(EmBlockKind::App),
        "mockup" => Some(EmBlockKind::Mockup),
        _ => None,
    }
}

#[uniffi::export]
pub fn em_block_is_rendered_once(kind: EmBlockKind) -> bool {
    !matches!(kind, EmBlockKind::App | EmBlockKind::Mockup)
}

#[uniffi::export]
pub fn em_block_saves_to_library(kind: EmBlockKind) -> bool {
    matches!(
        kind,
        EmBlockKind::Mermaid | EmBlockKind::SvgImage | EmBlockKind::SvgSteps
    )
}

#[uniffi::export]
pub fn em_sha256_hex(source: String) -> String {
    let digest = Sha256::digest(source.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_and_hash() {
        assert_eq!(
            em_block_classify(Some("  Mermaid title=x".into())),
            Some(EmBlockKind::Mermaid)
        );
        assert_eq!(
            em_block_classify(Some("html-app extra".into())),
            Some(EmBlockKind::App)
        );
        assert_eq!(em_block_classify(Some("html".into())), None);
        assert_eq!(em_block_classify(None), None);
        assert!(em_block_saves_to_library(EmBlockKind::SvgSteps));
        assert!(!em_block_saves_to_library(EmBlockKind::Math));
        assert!(!em_block_is_rendered_once(EmBlockKind::App));
        assert!(!em_block_is_rendered_once(EmBlockKind::Mockup));
        assert_eq!(em_sha256_hex(String::new()).len(), 64);
    }
}
