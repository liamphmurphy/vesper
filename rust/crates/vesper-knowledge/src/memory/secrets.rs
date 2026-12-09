//! Credential detection for memory entries, delegating to
//! `vesper_core::secretscan::detect_secret`.

/// Names the kind of credential the texts contain, or `""` if none.
pub fn detect_secret<S: AsRef<str>>(texts: &[S]) -> &'static str {
    vesper_core::secretscan::detect_secret(texts)
}

/// Names the kind of credential a single text contains, or `""` if none.
pub fn detect_secret_one(text: &str) -> &'static str {
    vesper_core::secretscan::detect_secret(&[text])
}
