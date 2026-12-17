use super::*;
#[test]
fn links_use_the_shared_allowlist() {
    assert_eq!(target("vesper://mission").as_deref(), Some("/mission"));
    assert_eq!(target(ACTIVATE).as_deref(), Some(""));
    for uri in [
        "vesper://chat/../../private",
        "file:///etc/issue",
        "vesper://capture?cmd=run",
        "vesper://activate/launch",
    ] {
        assert!(target(uri).is_none());
    }
}
