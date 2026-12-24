//! HTTP Client toolbar item ID encoding/decoding (`HttpClientNav.swift`).

/// Result of parsing an `"env:<id>"` menu item id.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavHttpEnvParseResult {
    NotAnEnvItem,
    ClearEnvironment,
    Environment { id: String },
}

#[cfg(test)]
mod tests {}
