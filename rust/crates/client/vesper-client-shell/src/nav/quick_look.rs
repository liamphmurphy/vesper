//! Quick Look filename sanitization and index clamping (`QuickLookLogic.swift`).

/// Clamps an optional preview index into `[0, count - 1]`, or `0` when empty/none.
#[uniffi::export]
pub fn sh_nav_quicklook_clamp_index(index: Option<i64>, count: i64) -> i64 {
    if count <= 0 {
        return 0;
    }
    let Some(idx) = index else {
        return 0;
    };
    idx.clamp(0, count - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_and_safe_filename() {
        assert_eq!(sh_nav_quicklook_clamp_index(None, 5), 0);
        assert_eq!(sh_nav_quicklook_clamp_index(Some(9), 5), 4);
        assert_eq!(sh_nav_quicklook_clamp_index(Some(-2), 5), 0);
        assert_eq!(sh_nav_quicklook_clamp_index(Some(1), 0), 0);
    }
}
