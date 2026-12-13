//! Tests of test-environment inference and validation.

use std::collections::HashMap;

use super::infer::{port_pair, service_name, shell_fields};
use super::*;

fn files(entries: &[(&str, &str)]) -> HashMap<String, Vec<u8>> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
        .collect()
}

// Vesper's own CI is the case that started this: its Postgres service and
// localhost TEST_DATABASE_URL must become a service the turn reaches by name.
#[test]
fn infer_from_vespers_ci() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../.github/workflows/ci.yml"
    );
    let ci = std::fs::read(path).unwrap();
    let r = infer(&HashMap::from([(
        ".github/workflows/ci.yml".to_string(),
        ci,
    )]));
    assert_eq!(r.services.len(), 1, "services = {:?}", r.services);
    let s = &r.services[0];
    assert_eq!(s.name, "postgres");
    assert_eq!(s.image, "postgres:17-alpine");
    assert_eq!(s.env["POSTGRES_PASSWORD"], "vesper");
    assert_eq!(s.healthcheck, ["CMD-SHELL", "pg_isready -U vesper"]);
    assert_eq!(s.tmpfs, ["/var/lib/postgresql/data"]);
    assert_eq!(
        s.expose["TEST_DATABASE_URL"],
        "postgres://vesper:vesper@postgres:5432/vesper?sslmode=disable"
    );
}

#[test]
fn infer_skips_what_only_actions_can_evaluate() {
    let wf = r#"
jobs:
  test:
    services:
      db:
        image: ${{ matrix.db }}
      cache:
        image: redis:7
        env:
          TOKEN: ${{ secrets.TOKEN }}
        ports: ["6380:6379"]
    env:
      REDIS_URL: redis://localhost:6380/0
      OTHER: https://example.com
"#;
    let r = infer(&files(&[(".github/workflows/t.yml", wf)]));
    assert_eq!(r.services.len(), 1, "services = {:?}", r.services);
    assert_eq!(r.services[0].name, "cache");
    assert!(r.services[0].env.is_empty());
    let got = &r.services[0].expose;
    assert_eq!(got.len(), 1, "expose = {got:?}");
    assert_eq!(got["REDIS_URL"], "redis://cache:6379/0");
}

#[test]
fn infer_from_compose_keeps_backing_services_only() {
    let compose = r#"
services:
  api:
    build: ./server
  web:
    image: ghcr.io/acme/web:latest
  postgres:
    image: postgres:16
    environment:
      - POSTGRES_PASSWORD=pw
      - POSTGRES_USER=${PGUSER}
    tmpfs:
      - /var/lib/postgresql/data:rw,size=1g
    healthcheck:
      test: ["CMD", "pg_isready"]
  redis:
    image: redis:7-alpine
    tmpfs: /data
"#;
    let r = infer(&files(&[("docker-compose.yml", compose)]));
    let names: Vec<&str> = r.services.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["postgres", "redis"]);
    let pg = &r.services[0];
    assert_eq!(
        pg.env.get("POSTGRES_PASSWORD").map(String::as_str),
        Some("pw")
    );
    assert!(!pg.env.contains_key("POSTGRES_USER"));
    assert_eq!(pg.healthcheck, ["CMD", "pg_isready"]);
    assert_eq!(pg.tmpfs, ["/var/lib/postgresql/data"]);
    assert_eq!(r.services[1].tmpfs, ["/data"]);
}

#[test]
fn infer_prefers_ci_over_compose() {
    let r = infer(&files(&[
        (
            ".github/workflows/ci.yml",
            "jobs:\n  t:\n    services:\n      mysql:\n        image: mysql:8\n",
        ),
        (
            "compose.yaml",
            "services:\n  postgres:\n    image: postgres:17\n",
        ),
    ]));
    assert_eq!(r.services.len(), 1, "services = {:?}", r.services);
    assert_eq!(r.services[0].name, "mysql");
}

// A document whose structure doesn't fit the typed struct contributes nothing.
#[test]
fn infer_ignores_documents_of_another_shape() {
    let r = infer(&files(&[
        (".github/workflows/a.yml", "jobs: [1, 2]\n"),
        (
            "compose.yaml",
            "services:\n  redis:\n    image: redis:7\n    healthcheck: yes\n",
        ),
        ("docker-compose.yml", "- not a map\n"),
    ]));
    assert!(r.is_empty(), "recipe = {r:?}");
}

// The same image under one name in two jobs is one service both jobs'
// variables reach; another image under that name is skipped.
#[test]
fn infer_merges_a_service_repeated_across_jobs() {
    let wf = r#"
jobs:
  e2e:
    services:
      postgres:
        image: postgres:17
        ports: ["5433:5432"]
    steps:
      - env:
          E2E_DB: postgres://localhost:5433/x
  unit:
    services:
      postgres:
        image: postgres:17
        ports: [5432]
        options: >-
          --health-cmd "pg_isready -U x" --tmpfs /var/lib/pg:rw --tmpfs=/tmp/../tmp
    env:
      DB: postgres://127.0.0.1:5432/x
"#;
    let r = infer(&files(&[(".github/workflows/ci.yml", wf)]));
    assert_eq!(r.services.len(), 1, "services = {:?}", r.services);
    let s = &r.services[0];
    // The first job (by name) defined it, without options.
    assert!(s.healthcheck.is_empty() && s.tmpfs.is_empty(), "{s:?}");
    assert_eq!(s.expose["E2E_DB"], "postgres://postgres:5432/x");
    assert_eq!(s.expose["DB"], "postgres://postgres:5432/x");
}

#[test]
fn infer_helpers() {
    assert_eq!(service_name("My DB!"), "my-db");
    assert_eq!(service_name("--"), "");
    assert_eq!(
        port_pair("127.0.0.1:6379:6379/tcp"),
        ("6379".into(), "6379".into())
    );
    assert_eq!(port_pair("5432"), ("5432".into(), "5432".into()));
    assert_eq!(port_pair("a:b:c:d"), (String::new(), String::new()));
    assert_eq!(
        shell_fields(r#"--health-cmd "pg_isready -U x" --x='a b'"#),
        ["--health-cmd", "pg_isready -U x", "--x=a b"]
    );
}

#[test]
fn parse_nix_manifest_both_layouts() {
    let v2 = r#"{"version":2,"elements":[
      {"attrPath":"legacyPackages.aarch64-linux.protobuf","originalUrl":"flake:nixpkgs","url":"github:NixOS/nixpkgs/abc"},
      {"attrPath":"packages.x86_64-linux.default","originalUrl":"github:acme/tool"},
      {"storePaths":["/nix/store/x-hand"]}]}"#;
    assert_eq!(
        parse_nix_manifest(v2.as_bytes()),
        ["github:acme/tool#default", "nixpkgs#protobuf"]
    );
    let v3 = r#"{"version":3,"elements":{"jdk":{"attrPath":"legacyPackages.x86_64-linux.jdk21","originalUrl":"flake:nixpkgs"}}}"#;
    assert_eq!(parse_nix_manifest(v3.as_bytes()), ["nixpkgs#jdk21"]);
    assert!(parse_nix_manifest(b"not json").is_empty());
}

#[test]
fn recipe_nix_packages() {
    let r = Recipe {
        nix_packages: vec!["nixpkgs#jq".into()],
        ..Recipe::default()
    };
    let (r, changed) = r.add_nix_packages(&[
        "nixpkgs#protobuf".into(),
        "nixpkgs#jq".into(),
        "bad; rm -rf /".into(),
    ]);
    assert!(changed);
    assert_eq!(r.nix_packages, ["nixpkgs#jq", "nixpkgs#protobuf"]);
    assert!(!r.add_nix_packages(&["nixpkgs#jq".into()]).1);
    let script = r.nix_install_script();
    assert!(
        script.contains("nix profile install 'nixpkgs#jq' 'nixpkgs#protobuf' ||"),
        "{script}"
    );
    assert_eq!(Recipe::default().nix_install_script(), "");
    let mut bad = Recipe {
        nix_packages: vec!["nixpkgs#x'; touch /tmp/p; '".into()],
        ..Recipe::default()
    };
    assert!(bad.validate().is_err());
}

#[test]
fn recipe_nix_install_script_orders_priority_first_and_retries_collisions() {
    let r = Recipe {
        nix_packages: vec![
            "nixpkgs#cargo".into(),
            "nixpkgs#hyperfine".into(),
            "nixpkgs#rustc".into(),
            "nixpkgs#rustup".into(),
        ],
        ..Recipe::default()
    };
    let script = r.nix_install_script_ordered(&["nixpkgs#rustc".into(), "nixpkgs#cargo".into()]);
    // Priority-first (Space/persona) packages come ahead of remaining repo recipe packages.
    assert!(
        script.contains(
            "nix profile install 'nixpkgs#rustc' 'nixpkgs#cargo' 'nixpkgs#hyperfine' 'nixpkgs#rustup' || {"
        ),
        "{script}"
    );
    // Fallback installs per package and retries priority collisions at lower Nix priorities.
    assert!(
        script.contains("already provides the following file")
            && script.contains("nix profile install --priority \"$_vesper_prio\" \"$_vesper_pkg\""),
        "{script}"
    );
}

#[test]
fn recipe_json_matches_go() {
    let r: Recipe =
        serde_json::from_str(r#"{"services":null,"nix_packages":["nixpkgs#jq"]}"#).unwrap();
    assert_eq!(r.nix_packages, ["nixpkgs#jq"]);
    assert_eq!(
        serde_json::to_string(&r).unwrap(),
        r#"{"nix_packages":["nixpkgs#jq"]}"#
    );
    assert_eq!(serde_json::to_string(&Recipe::default()).unwrap(), "{}");
}

#[test]
fn repo_key_names_one_repository() {
    for url in [
        "git@github.com:Acme/App.git",
        "https://github.com/acme/app",
        "https://x-access-token@github.com/acme/app.git/",
        "ssh://git@github.com/acme/app.git",
    ] {
        assert_eq!(repo_key(url), "github.com/acme/app", "{url}");
    }
}
