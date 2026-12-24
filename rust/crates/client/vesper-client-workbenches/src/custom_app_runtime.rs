//! Portable SQL DDL detection, capability approval queue rules, Nix/mount input parsing,
//! HLS/media relay URL selection, and nav/icon resolution for `CustomAppScreen`.

/// Selects the preferred relay URL for HLS or local media playback (LAN URL if non-empty, else loopback).
#[uniffi::export]
pub fn wb_custom_app_select_relay_url(lan_url: String, loopback_url: String) -> String {
    if lan_url.is_empty() {
        loopback_url
    } else {
        lan_url
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_url_nav_and_icon_helpers() {
        assert_eq!(
            wb_custom_app_select_relay_url(
                "http://192.168.1.5:9000".into(),
                "http://127.0.0.1:9000".into()
            ),
            "http://192.168.1.5:9000"
        );
        assert_eq!(
            wb_custom_app_select_relay_url("".into(), "http://127.0.0.1:9000".into()),
            "http://127.0.0.1:9000"
        );
    }
}
