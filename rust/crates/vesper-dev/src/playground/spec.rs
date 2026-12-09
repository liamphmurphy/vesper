//! Playground spec validation and routing, ported from
//! `server/internal/playground/spec.go`.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use vesper_harness::agentdef::{Service, validate_services};

pub const MAX_PROCESSES: usize = 4;
pub const MAX_SETUP: usize = 10;
pub const MAX_ROUTES: usize = 10;
const MAX_COMMAND: usize = 2000;
const MAX_ENV_VALUE: usize = 4096;
const MAX_NIX_PACKAGES: usize = 40;

/// Where the gateway serves the playground's own pages (its OpenAPI document
/// and logs); the app can't route it.
pub const RESERVED_PREFIX: &str = "/__vesper";

const RESERVED_NAMES: [&str; 5] = ["setup", "tools", "gateway", "playground", "localhost"];

/// What a playground runs, as the agent declares it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repository: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub directory: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<Service>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup: Vec<String>,
    #[serde(default)]
    pub processes: Vec<Process>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub openapi: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub openapi_inferred: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub openapi_commit: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nix_packages: Vec<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One long-running part of the app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub port: i32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

impl Process {
    /// Reports a process that serves nothing.
    pub fn background(&self) -> bool {
        self.port == 0
    }
}

/// Sends requests under `path` to a process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub path: String,
    pub process: String,
}

/// A spec that fails [`Spec::validate`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("playground: {msg}")]
pub struct InvalidError {
    pub msg: String,
}

fn invalid(msg: impl Into<String>) -> InvalidError {
    InvalidError { msg: msg.into() }
}

fn valid_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() || s.len() > 31 {
        return false;
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn valid_env_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn valid_commit(s: &str) -> bool {
    (7..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Matches Go `testenv.installableRe`: `^[A-Za-z0-9][A-Za-z0-9._+/:-]*#[A-Za-z0-9._+-]+$`.
fn valid_nix_installable(s: &str) -> bool {
    let Some((lhs, rhs)) = s.split_once('#') else {
        return false;
    };
    if lhs.is_empty() || rhs.is_empty() || rhs.contains('#') {
        return false;
    }
    let mut lchars = lhs.chars();
    let first_ok = lchars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let lhs_ok =
        lchars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '/' | ':' | '-'));
    let rhs_ok = rhs
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    first_ok && lhs_ok && rhs_ok
}

fn posix_clean(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let rooted = p.starts_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(&last) = stack.last() {
                    if last != ".." {
                        stack.pop();
                    } else if !rooted {
                        stack.push("..");
                    }
                } else if !rooted {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }
    if rooted {
        format!("/{}", stack.join("/"))
    } else if stack.is_empty() {
        ".".to_owned()
    } else {
        stack.join("/")
    }
}

fn relative_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && posix_clean(p) == p
        && p != "."
        && p != ".."
        && !p.starts_with("../")
}

/// Reports whether `p` is `prefix` or a path below it.
pub(crate) fn under(p: &str, prefix: &str) -> bool {
    if prefix == "/" {
        return true;
    }
    p == prefix
        || p.strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn valid_env(field: &str, env: &BTreeMap<String, String>) -> Result<(), InvalidError> {
    for (k, v) in env {
        if !valid_env_name(k) {
            return Err(invalid(format!(
                "{field}: {k:?} isn't an environment variable name"
            )));
        }
        let upper = k.to_uppercase();
        if upper.starts_with("VESPER_") || upper.starts_with("LAZYAGENTS_") {
            return Err(invalid(format!("{field}: {k} is reserved for the runner")));
        }
        if v.len() > MAX_ENV_VALUE {
            return Err(invalid(format!(
                "{field}: {k} is longer than {MAX_ENV_VALUE} characters"
            )));
        }
    }
    Ok(())
}

impl Spec {
    /// Checks a spec and fills its defaults (the catch-all route).
    pub fn validate(&mut self) -> Result<(), InvalidError> {
        if !self.directory.is_empty() && self.directory != "." && !relative_path(&self.directory) {
            return Err(invalid("directory must stay inside the workspace"));
        }

        if let Err(err) = validate_services(&mut self.services) {
            return Err(invalid(err.to_string()));
        }

        let mut names: HashMap<String, &'static str> = HashMap::new();
        for svc in &self.services {
            names.insert(svc.name.clone(), "service");
        }

        if self.processes.is_empty() || self.processes.len() > MAX_PROCESSES {
            return Err(invalid(format!("declare 1 to {MAX_PROCESSES} processes")));
        }

        for p in &mut self.processes {
            p.name = p.name.trim().to_owned();
            p.command = p.command.trim().to_owned();
            p.dir = p.dir.trim().to_owned();
            if !valid_name(&p.name) || RESERVED_NAMES.contains(&p.name.as_str()) {
                return Err(invalid(format!(
                    "process name {:?} must be lowercase letters, digits, - or _, and not {}",
                    p.name,
                    RESERVED_NAMES.join(", ")
                )));
            }
            if let Some(kind) = names.get(&p.name) {
                return Err(invalid(format!(
                    "process {:?} has the same name as a {kind}",
                    p.name
                )));
            }
            names.insert(p.name.clone(), "process");
            if p.command.is_empty() || p.command.len() > MAX_COMMAND {
                return Err(invalid(format!(
                    "process {:?} needs a command of at most {MAX_COMMAND} characters",
                    p.name
                )));
            }
            if p.port < 0 || p.port > 65535 {
                return Err(invalid(format!(
                    "process {:?}: port {} isn't a port",
                    p.name, p.port
                )));
            }
            if !p.background() {
                names.insert(p.name.clone(), "served");
            }
            if !p.dir.is_empty() && !relative_path(&p.dir) {
                return Err(invalid(format!(
                    "process {:?}: dir {:?} must be a path inside the workspace",
                    p.name, p.dir
                )));
            }
            valid_env(&format!("process {}", p.name), &p.env)?;
        }

        if self.setup.len() > MAX_SETUP {
            return Err(invalid(format!("at most {MAX_SETUP} setup commands")));
        }
        for (i, c) in self.setup.iter_mut().enumerate() {
            let trimmed = c.trim().to_owned();
            if trimmed.is_empty() || trimmed.len() > MAX_COMMAND {
                return Err(invalid(format!(
                    "setup command {} must be 1 to {MAX_COMMAND} characters",
                    i + 1
                )));
            }
            *c = trimmed;
        }

        valid_env("env", &self.env)?;

        if self.routes.len() > MAX_ROUTES {
            return Err(invalid(format!("at most {MAX_ROUTES} routes")));
        }
        let mut seen: HashSet<String> = HashSet::new();
        for r in &mut self.routes {
            let raw = r.path.trim().to_owned();
            r.path = if raw.len() > 1 {
                raw.strip_suffix('/').unwrap_or(&raw).to_owned()
            } else {
                raw.clone()
            };
            if !r.path.starts_with('/') || posix_clean(&r.path) != r.path {
                return Err(invalid(format!(
                    "route {raw:?} must be a clean path starting with /"
                )));
            }
            if under(&r.path, RESERVED_PREFIX) {
                return Err(invalid(format!(
                    "route {:?}: {RESERVED_PREFIX} is the playground's own",
                    r.path
                )));
            }
            match names.get(&r.process).copied() {
                Some("served") => {}
                Some("process") => {
                    return Err(invalid(format!(
                        "route {:?} goes to {:?}, which has no port",
                        r.path, r.process
                    )));
                }
                _ => {
                    return Err(invalid(format!(
                        "route {:?} goes to {:?}, which isn't a process",
                        r.path, r.process
                    )));
                }
            }
            if !seen.insert(r.path.clone()) {
                return Err(invalid(format!("two routes for {:?}", r.path)));
            }
        }

        let Some(served_idx) = self.processes.iter().position(|p| !p.background()) else {
            return Err(invalid("at least one process needs a port to serve"));
        };
        if !seen.contains("/") {
            self.routes.push(Route {
                path: "/".to_owned(),
                process: self.processes[served_idx].name.clone(),
            });
        }

        self.openapi = self.openapi.trim().to_owned();
        if !self.openapi.is_empty() {
            let ext = self
                .openapi
                .rsplit_once('.')
                .map(|(_, e)| e)
                .unwrap_or_default();
            if !relative_path(&self.openapi) || !matches!(ext, "yaml" | "yml" | "json") {
                return Err(invalid(format!(
                    "openapi {:?} must be a .yaml, .yml or .json file inside the workspace",
                    self.openapi
                )));
            }
        }
        self.openapi_commit = self.openapi_commit.trim().to_owned();
        if !self.openapi_commit.is_empty() && !valid_commit(&self.openapi_commit) {
            return Err(invalid(format!(
                "openapi_commit {:?} must be a commit hash",
                self.openapi_commit
            )));
        }
        if (self.openapi_inferred || !self.openapi_commit.is_empty()) && self.openapi.is_empty() {
            return Err(invalid("an inferred document needs its openapi path"));
        }

        if self.nix_packages.len() > MAX_NIX_PACKAGES {
            return Err(invalid(format!("at most {MAX_NIX_PACKAGES} Nix packages")));
        }
        for pkg in &self.nix_packages {
            if !valid_nix_installable(pkg) {
                return Err(invalid(format!(
                    "nix package {pkg} must look like nixpkgs#protobuf"
                )));
            }
        }

        Ok(())
    }

    /// Returns the process serving a request path: the longest route that is
    /// the path or a directory above it.
    pub fn route(&self, path: &str) -> Option<&Process> {
        let mut best: Option<&Route> = None;
        for r in &self.routes {
            if under(path, &r.path) && best.is_none_or(|b| r.path.len() > b.path.len()) {
                best = Some(r);
            }
        }
        let chosen = best?;
        self.processes.iter().find(|p| p.name == chosen.process)
    }

    /// What a setup command or process sees: what services expose, then the
    /// spec's env, then the process's own.
    pub fn process_env(&self, p: Option<&Process>) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        for svc in &self.services {
            for (k, v) in &svc.expose {
                env.insert(k.clone(), v.clone());
            }
        }
        for (k, v) in &self.env {
            env.insert(k.clone(), v.clone());
        }
        if let Some(proc) = p {
            for (k, v) in &proc.env {
                env.insert(k.clone(), v.clone());
            }
        }
        env
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn vesper_spec() -> Spec {
        Spec {
            services: vec![Service {
                name: "postgres".to_owned(),
                image: "postgres:17-alpine".to_owned(),
                expose: BTreeMap::from([(
                    "DATABASE_URL".to_owned(),
                    "postgres://postgres@postgres/postgres".to_owned(),
                )]),
                ..Default::default()
            }],
            setup: vec!["cd server && go run ./cmd/vesper migrate".to_owned()],
            processes: vec![
                Process {
                    name: "api".to_owned(),
                    command: "go run ./cmd/vesper serve".to_owned(),
                    dir: "server".to_owned(),
                    port: 8000,
                    ..Default::default()
                },
                Process {
                    name: "web".to_owned(),
                    command: "npm run dev -- -H 0.0.0.0".to_owned(),
                    dir: "web".to_owned(),
                    port: 3000,
                    env: BTreeMap::from([(
                        "API_INTERNAL_URL".to_owned(),
                        "http://api:8000".to_owned(),
                    )]),
                },
            ],
            routes: vec![
                Route {
                    path: "/api/".to_owned(),
                    process: "api".to_owned(),
                },
                Route {
                    path: "/events".to_owned(),
                    process: "api".to_owned(),
                },
                Route {
                    path: "/".to_owned(),
                    process: "web".to_owned(),
                },
            ],
            env: BTreeMap::from([("DATABASE_URL".to_owned(), "postgres://override".to_owned())]),
            openapi: "api/openapi.yaml".to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn route_sends_each_path_to_longest_matching_process() {
        let mut s = vesper_spec();
        s.validate().expect("valid");
        for (path, want) in [
            ("/", "web"),
            ("/chat/123", "web"),
            ("/api", "api"),
            ("/api/v1/runs", "api"),
            ("/apis", "web"),
            ("/events", "api"),
            ("/events/stream", "api"),
            ("/eventsource-shim", "web"),
            ("/_next/static/a.js", "web"),
        ] {
            let got = s.route(path).expect("route");
            assert_eq!(got.name, want, "route({path:?})");
        }
    }

    #[test]
    fn validate_defaults_to_first_process() {
        let mut s = Spec {
            processes: vec![Process {
                name: "app".to_owned(),
                command: "npm start".to_owned(),
                port: 3000,
                ..Default::default()
            }],
            ..Default::default()
        };
        s.validate().expect("valid");
        assert_eq!(s.route("/anything").expect("route").name, "app");
    }

    #[test]
    fn validate_refuses_escape_or_collision() {
        type Mutator = Box<dyn Fn(&mut Spec)>;
        let cases: Vec<(&str, Mutator)> = vec![
            ("no processes", Box::new(|s| s.processes.clear())),
            (
                "dir outside workspace",
                Box::new(|s| s.processes[0].dir = "../etc".to_owned()),
            ),
            (
                "absolute dir",
                Box::new(|s| s.processes[0].dir = "/etc".to_owned()),
            ),
            (
                "route to portless process",
                Box::new(|s| s.processes[0].port = 0),
            ),
            (
                "process named a service",
                Box::new(|s| s.processes[0].name = "postgres".to_owned()),
            ),
            (
                "reserved name",
                Box::new(|s| s.processes[0].name = "setup".to_owned()),
            ),
            (
                "route to gateway",
                Box::new(|s| {
                    s.routes.push(Route {
                        path: "/__vesper/logs".to_owned(),
                        process: "api".to_owned(),
                    })
                }),
            ),
            (
                "route to service",
                Box::new(|s| s.routes[0].process = "postgres".to_owned()),
            ),
            (
                "dirty route",
                Box::new(|s| s.routes[0].path = "/api/../admin".to_owned()),
            ),
            (
                "vesper runner env",
                Box::new(|s| {
                    s.env.insert("VESPER_RUN_ID".to_owned(), "x".to_owned());
                }),
            ),
            (
                "legacy runner env",
                Box::new(|s| {
                    s.env.insert("LAZYAGENTS_RUN_ID".to_owned(), "x".to_owned());
                }),
            ),
            (
                "openapi outside",
                Box::new(|s| s.openapi = "../secrets.json".to_owned()),
            ),
            (
                "openapi not a spec",
                Box::new(|s| s.openapi = "README.md".to_owned()),
            ),
            ("empty setup", Box::new(|s| s.setup = vec![" ".to_owned()])),
            (
                "long command",
                Box::new(|s| s.processes[0].command = "x".repeat(2001)),
            ),
        ];

        for (name, mutate) in cases {
            let mut s = vesper_spec();
            mutate(&mut s);
            assert!(s.validate().is_err(), "{name} should fail validation");
        }
    }

    #[test]
    fn process_env_layers_correctly() {
        let s = vesper_spec();
        let env = s.process_env(Some(&s.processes[1]));
        assert_eq!(
            env.get("DATABASE_URL").map(String::as_str),
            Some("postgres://override")
        );
        assert_eq!(
            env.get("API_INTERNAL_URL").map(String::as_str),
            Some("http://api:8000")
        );
    }

    #[test]
    fn background_processes_serve_nothing() {
        let mut s = Spec {
            processes: vec![
                Process {
                    name: "runner".to_owned(),
                    command: "vesper runner".to_owned(),
                    ..Default::default()
                },
                Process {
                    name: "web".to_owned(),
                    command: "npm start".to_owned(),
                    port: 3000,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        s.validate().expect("valid");
        assert_eq!(s.route("/").expect("route").name, "web");

        let bad_specs = [
            Spec {
                processes: vec![
                    Process {
                        name: "runner".to_owned(),
                        command: "x".to_owned(),
                        ..Default::default()
                    },
                    Process {
                        name: "web".to_owned(),
                        command: "y".to_owned(),
                        port: 1,
                        ..Default::default()
                    },
                ],
                routes: vec![Route {
                    path: "/jobs".to_owned(),
                    process: "runner".to_owned(),
                }],
                ..Default::default()
            },
            Spec {
                processes: vec![Process {
                    name: "runner".to_owned(),
                    command: "x".to_owned(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            Spec {
                processes: vec![Process {
                    name: "web".to_owned(),
                    command: "y".to_owned(),
                    port: -1,
                    ..Default::default()
                }],
                ..Default::default()
            },
        ];
        for mut bad in bad_specs {
            assert!(bad.validate().is_err());
        }
    }

    #[test]
    fn validate_checks_nix_packages_and_inferred_commit() {
        let ok = Spec {
            processes: vec![Process {
                name: "web".to_owned(),
                command: "y".to_owned(),
                port: 1,
                ..Default::default()
            }],
            nix_packages: vec!["nixpkgs#protobuf".to_owned()],
            openapi: ".vesper-run/playground/openapi.json".to_owned(),
            openapi_inferred: true,
            openapi_commit: "9f17116".to_owned(),
            ..Default::default()
        };
        let mut valid = ok.clone();
        valid.validate().expect("valid");

        let mut bad1 = ok.clone();
        bad1.nix_packages = vec!["nixpkgs#jq; rm -rf /".to_owned()];
        assert!(bad1.validate().is_err());

        let mut bad2 = ok.clone();
        bad2.openapi_commit = "HEAD".to_owned();
        assert!(bad2.validate().is_err());

        let mut bad3 = ok;
        bad3.openapi.clear();
        assert!(bad3.validate().is_err());
    }
}
