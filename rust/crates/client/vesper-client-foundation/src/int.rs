//! [`FoInt`]: a 64-bit integer that reaches Swift as `Int`, not `Int64`.
//!
//! Rust-owned domain records (`rust_owned: true` in `domain-api-schemas.yaml`) use it for the
//! fields Swift code has always seen as `Int`, so views keep doing `count + 1` and
//! `ForEach(0..<n)` without `Int(...)` conversions. The Swift mapping lives in
//! `rust/vesper-client/uniffi.toml` (`custom_types.FoInt`); on 64-bit Apple platforms the
//! conversion is lossless.

use serde::{Deserialize, Serialize};

/// A 64-bit integer that UniFFI lifts to Swift `Int`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct FoInt(pub i64);

uniffi::custom_type!(FoInt, i64, {
    lower: |value| value.0,
    try_lift: |value| Ok(FoInt(value)),
});

impl From<i64> for FoInt {
    fn from(value: i64) -> Self {
        FoInt(value)
    }
}

impl From<FoInt> for i64 {
    fn from(value: FoInt) -> Self {
        value.0
    }
}

impl From<usize> for FoInt {
    fn from(value: usize) -> Self {
        FoInt(i64::try_from(value).unwrap_or(i64::MAX))
    }
}

impl std::fmt::Display for FoInt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_as_a_plain_number() {
        assert_eq!(serde_json::to_string(&FoInt(42)).unwrap(), "42");
        assert_eq!(serde_json::from_str::<FoInt>("-7").unwrap(), FoInt(-7));
        assert_eq!(FoInt::from(3usize), FoInt(3));
    }
}
