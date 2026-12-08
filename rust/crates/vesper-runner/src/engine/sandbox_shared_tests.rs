use super::*;

fn spec(services: &[&str], pkgs: &[&str]) -> PlaygroundSpec {
    PlaygroundSpec {
        services: services
            .iter()
            .map(|n| Service {
                name: (*n).to_string(),
                ..Service::default()
            })
            .collect(),
        nix_packages: pkgs.iter().map(|p| (*p).to_string()).collect(),
        ..PlaygroundSpec::default()
    }
}

#[test]
fn starting_step_names_what_starts() {
    assert_eq!(
        starting_step(&spec(&[], &["nixpkgs#go"])),
        "Installing tools"
    );
    assert_eq!(starting_step(&spec(&[], &[])), "Installing tools");
    assert_eq!(starting_step(&spec(&["db"], &[])), "Starting db");
    assert_eq!(
        starting_step(&spec(&["db", "cache", "queue"], &["nixpkgs#go"])),
        "Starting db, cache and queue, installing tools"
    );
}

#[test]
fn names_stay_within_a_dns_label() {
    let id = Uuid::parse_str("0190d4e5-7a3b-7c2d-8e9f-0123456789ab").expect("uuid");
    assert_eq!(playground_key(id), "0123456789ab");
    assert_eq!(playground_network(id), "vesper-play-0123456789ab");
    assert!(playground_network(id).len() <= 63);
    assert_eq!(proxy_network_name("k1"), "vesper-dkr-k1");
    assert_eq!(service_network_name("k1"), "vesper-svc-k1");
    assert_eq!(service_container_name("k1", "pg"), "vesper-svc-k1-pg");
}

#[test]
fn scripts_quote_their_arguments() {
    assert_eq!(setup_script(&[]), "set -e\n");
    assert_eq!(
        setup_script(&["make a && make b".into(), "ls".into()]),
        "set -e\n(cd /workspace && make a && make b\n)\n(cd /workspace && ls\n)\n"
    );
    assert_eq!(
        process_script("web dir", "go run ."),
        "export PATH=/workspace/.vesper-run/playground-profile/bin:\"$PATH\"\nmkdir -p -- 'web dir' && cd -- 'web dir' || exit 1\ngo run ."
    );
    assert!(!process_script("", "x").contains("mkdir"));
    let install = nix_install_script(&["nixpkgs#go".into(), "it's".into()]);
    assert!(install.contains("nix profile install --profile '/workspace/.vesper-run/playground-profile' 'nixpkgs#go' 'it'\\''s'"));
    assert!(install.contains("echo 'tools already installed'"));
    assert_eq!(join_and(&["a".into(), "b".into()]), "a and b");
    assert_eq!(join_and(&[]), "");
}

#[test]
fn tunables_can_be_changed() {
    let t = Tunable::new(Duration::from_secs(2));
    assert_eq!(t.get(), Duration::from_secs(2));
    t.set(Duration::from_millis(30));
    assert_eq!(t.get(), Duration::from_millis(30));
}
