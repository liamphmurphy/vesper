//! A first recipe from what a repository already declares. Port of
//! `server/internal/testenv/infer.go`.
//!
//! Go decodes YAML into typed structs (`yaml.v3`); here documents are walked
//! as [`serde_yaml::Value`] with the same outcome: a document whose structure
//! doesn't fit (say `jobs` is a list) contributes nothing, scalars decode
//! into string fields, and only string, integer, float and bool values count
//! as literal map values. One known difference: a float Go would print in
//! exponent form (`1e+21`) prints in full here.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde_yaml::{Mapping, Value};
use vesper_harness::agentdef::{MAX_SERVICES, Service};

use super::Recipe;
use crate::chatmodels::subscription::go_path_clean;

/// The files [`infer`] reads, relative to the checkout root.
pub const CANDIDATE_GLOBS: [&str; 6] = [
    ".github/workflows/*.yml",
    ".github/workflows/*.yaml",
    "docker-compose*.yml",
    "docker-compose*.yaml",
    "compose*.yml",
    "compose*.yaml",
];

/// Reads what a repository already declares for its tests. GitHub Actions
/// service containers are the best evidence, since CI runs the same tests:
/// their images, environment and health checks become services, and job
/// variables that reach them through localhost
/// (`TEST_DATABASE_URL=...@localhost:5432`) are rewritten to the service's
/// name. Without CI services, compose files contribute well-known backing
/// services only (databases, queues, caches, object stores), not the
/// application's own containers. `files` maps a path to its content.
pub fn infer(files: &HashMap<String, Vec<u8>>) -> Recipe {
    let mut paths: Vec<&String> = files.keys().collect();
    paths.sort();
    let mut services: Vec<Service> = Vec::new();
    // service → variables
    let mut expose: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    for p in &paths {
        if p.starts_with(".github/workflows/")
            && let Some(b) = files.get(*p)
        {
            from_workflow(b, &mut services, &mut expose);
        }
    }
    if services.is_empty() {
        for p in &paths {
            if !p.starts_with(".github/")
                && let Some(b) = files.get(*p)
            {
                from_compose(b, &mut services);
            }
        }
    }
    services.truncate(MAX_SERVICES);
    for s in &mut services {
        if let Some(vars) = expose.get(&s.name)
            && !vars.is_empty()
        {
            s.expose = vars.clone();
        }
    }
    let mut r = Recipe {
        services,
        ..Recipe::default()
    };
    if r.validate().is_err() {
        return Recipe::default(); // never hand the runner something it would refuse
    }
    r
}

#[allow(clippy::expect_used)] // static patterns, checked by the tests
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static testenv regex")
}

static SERVICE_NAME_RE: LazyLock<Regex> = LazyLock::new(|| re(r"[^a-z0-9_-]+"));

pub(super) fn service_name(key: &str) -> String {
    SERVICE_NAME_RE
        .replace_all(&key.to_lowercase(), "-")
        .trim_matches('-')
        .to_string()
}

/// Whether a workflow value is usable outside GitHub: no expressions, which
/// only Actions can evaluate.
fn literal(v: &str) -> bool {
    !v.is_empty() && !v.contains("${{")
}

/// A YAML mapping field, `Some(None)` when absent or null; `None` when it is
/// there but not a mapping (Go's decode error).
fn mapping<'a>(m: &'a Mapping, key: &str) -> Option<Option<&'a Mapping>> {
    match m.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::Mapping(v)) => Some(Some(v)),
        Some(_) => None,
    }
}

/// A YAML sequence field, as [`mapping`].
fn sequence<'a>(m: &'a Mapping, key: &str) -> Option<Option<&'a Vec<Value>>> {
    match m.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::Sequence(v)) => Some(Some(v)),
        Some(_) => None,
    }
}

/// A scalar decoded into a Go `string` field ("" when absent); `None` for a
/// collection (Go's decode error).
fn scalar_string(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Tagged(t)) => scalar_string(Some(&t.value)),
        Some(_) => None,
    }
}

/// `fmt.Sprint` of the value `yaml.v3` decodes into `any`, for the types Go
/// keeps (string, int, float64, bool); `None` for anything else.
fn kept_scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i.to_string())
            } else if n.is_f64() {
                n.as_f64().map(|f| f.to_string())
            } else {
                None // a uint64 past int64: Go keeps it as uint64, which it drops
            }
        }
        _ => None,
    }
}

/// A mapping's string keys (Go's `map[string]any` decode).
fn string_key(k: &Value) -> Option<String> {
    match k {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Keeps the literal scalar values of a YAML map.
fn string_map(m: Option<&Mapping>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(m) = m else { return out };
    for (k, v) in m {
        if let (Some(k), Some(s)) = (string_key(k), kept_scalar(v))
            && literal(&s)
        {
            out.insert(k, s);
        }
    }
    out
}

struct WorkflowService {
    image: String,
    env: Option<Mapping>,
    ports: Vec<Value>,
    options: String,
}

struct Job {
    env: Option<Mapping>,
    services: Vec<(String, WorkflowService)>,
    steps_env: Vec<Option<Mapping>>,
}

struct Workflow {
    env: Option<Mapping>,
    jobs: Vec<(String, Job)>,
}

/// Decodes a workflow the way Go's typed `yaml.Unmarshal` does, or `None`.
fn parse_workflow(b: &[u8]) -> Option<Workflow> {
    let doc: Value = serde_yaml::from_slice(b).ok()?;
    let root = match doc {
        Value::Null => {
            return Some(Workflow {
                env: None,
                jobs: Vec::new(),
            });
        }
        Value::Mapping(m) => m,
        _ => return None,
    };
    let env = mapping(&root, "env")?.cloned();
    let mut jobs = Vec::new();
    if let Some(js) = mapping(&root, "jobs")? {
        for (name, job) in js {
            let name = string_key(name)?;
            let job = match job {
                Value::Null => Mapping::new(),
                Value::Mapping(m) => m.clone(),
                _ => return None,
            };
            let mut services = Vec::new();
            if let Some(ss) = mapping(&job, "services")? {
                for (key, svc) in ss {
                    let key = string_key(key)?;
                    let svc = match svc {
                        Value::Null => Mapping::new(),
                        Value::Mapping(m) => m.clone(),
                        _ => return None,
                    };
                    services.push((
                        key,
                        WorkflowService {
                            image: scalar_string(svc.get("image"))?,
                            env: mapping(&svc, "env")?.cloned(),
                            ports: sequence(&svc, "ports")?.cloned().unwrap_or_default(),
                            options: scalar_string(svc.get("options"))?,
                        },
                    ));
                }
            }
            let mut steps_env = Vec::new();
            for step in sequence(&job, "steps")?.into_iter().flatten() {
                match step {
                    Value::Null => steps_env.push(None),
                    Value::Mapping(m) => steps_env.push(mapping(m, "env")?.cloned()),
                    _ => return None,
                }
            }
            jobs.push((
                name,
                Job {
                    env: mapping(&job, "env")?.cloned(),
                    services,
                    steps_env,
                },
            ));
        }
    }
    Some(Workflow { env, jobs })
}

fn from_workflow(
    b: &[u8],
    services: &mut Vec<Service>,
    expose: &mut HashMap<String, BTreeMap<String, String>>,
) {
    let Some(mut wf) = parse_workflow(b) else {
        return;
    };
    wf.jobs.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, mut job) in wf.jobs {
        if job.services.is_empty() {
            continue;
        }
        // host port → service name and container port, for rewriting URLs.
        let mut ports: HashMap<String, (String, String)> = HashMap::new();
        job.services.sort_by(|a, b| a.0.cmp(&b.0));
        for (key, svc) in &job.services {
            let name = service_name(key);
            if name.is_empty() || !literal(&svc.image) {
                continue;
            }
            // Jobs often repeat one service (unit and e2e both want
            // Postgres): the same image is the same service, and both jobs'
            // variables reach it. A different image under a taken name is
            // skipped.
            if let Some(existing) = services.iter().find(|s| s.name == name) {
                if existing.image != svc.image {
                    continue;
                }
            } else {
                let mut s = Service {
                    name: name.clone(),
                    image: svc.image.clone(),
                    env: string_map(svc.env.as_ref()),
                    tmpfs: tmpfs_dirs(&svc.options),
                    ..Service::default()
                };
                let hc = health_cmd(&svc.options);
                if !hc.is_empty() {
                    s.healthcheck = vec!["CMD-SHELL".into(), hc];
                }
                services.push(s);
            }
            for p in &svc.ports {
                let (host, container) = port_pair(&sprint(p));
                if !host.is_empty() {
                    ports.insert(host, (name.clone(), container));
                }
            }
        }
        let mut vars = string_map(wf.env.as_ref());
        vars.extend(string_map(job.env.as_ref()));
        for step in &job.steps_env {
            for (k, v) in string_map(step.as_ref()) {
                vars.entry(k).or_insert(v);
            }
        }
        for (k, v) in vars {
            if let Some((svc, rewritten)) = through_service(&v, &ports) {
                expose.entry(svc).or_default().insert(k, rewritten);
            }
        }
    }
}

/// `fmt.Sprint` of a port entry.
fn sprint(v: &Value) -> String {
    match v {
        Value::Tagged(t) => sprint(&t.value),
        other => kept_scalar(other).unwrap_or_default(),
    }
}

/// Splits `5432:5432`, `127.0.0.1:6379:6379/tcp` or `5432` into the host and
/// container ports.
pub(super) fn port_pair(p: &str) -> (String, String) {
    let p = p.split_once('/').map_or(p, |(a, _)| a);
    let parts: Vec<&str> = p.split(':').collect();
    match parts.as_slice() {
        [a] => (a.to_string(), a.to_string()),
        [a, b] => (a.to_string(), b.to_string()),
        [_, b, c] => (b.to_string(), c.to_string()),
        _ => (String::new(), String::new()),
    }
}

static LOCAL_URL_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(localhost|127\.0\.0\.1):([0-9]+)"));

/// Rewrites a value that reaches a service through a published localhost
/// port to reach it by name, as a turn does.
fn through_service(v: &str, ports: &HashMap<String, (String, String)>) -> Option<(String, String)> {
    let caps = LOCAL_URL_RE.captures(v)?;
    let whole = caps.get(0)?.as_str();
    let (name, port) = ports.get(caps.get(2)?.as_str())?;
    Some((
        name.clone(),
        v.replacen(whole, &format!("{name}:{port}"), 1),
    ))
}

/// Pulls `--health-cmd` out of a service's docker create options.
fn health_cmd(options: &str) -> String {
    let args = shell_fields(options);
    for (i, a) in args.iter().enumerate() {
        if a == "--health-cmd"
            && let Some(next) = args.get(i + 1)
        {
            return next.clone();
        }
        if let Some(v) = a.strip_prefix("--health-cmd=") {
            return v.to_string();
        }
    }
    String::new()
}

/// Pulls `--tmpfs` mount targets out of a service's docker create options,
/// stripping any `:opts` suffix (such as `:rw,size=2g`) and discarding invalid
/// or duplicate paths.
fn tmpfs_dirs(options: &str) -> Vec<String> {
    let args = shell_fields(options);
    let mut raw = Vec::new();
    for (i, a) in args.iter().enumerate() {
        if a == "--tmpfs"
            && let Some(next) = args.get(i + 1)
        {
            raw.push(next.clone());
            continue;
        }
        if let Some(v) = a.strip_prefix("--tmpfs=") {
            raw.push(v.to_string());
        }
    }
    clean_tmpfs_dirs(&raw)
}

fn clean_tmpfs_dirs(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for spec in raw {
        let spec = spec.trim();
        let dir = spec.split_once(':').map_or(spec, |(d, _)| d);
        if !literal(dir) || dir.contains("${") {
            continue;
        }
        let dir = go_path_clean(dir);
        if !dir.starts_with('/') || dir == "/" || out.contains(&dir) {
            continue;
        }
        out.push(dir);
    }
    out
}

/// Splits on spaces, honoring single and double quotes.
pub(super) fn shell_fields(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut inside, mut quote) = (false, None::<char>);
    for r in s.chars() {
        if quote == Some(r) {
            quote = None;
        } else if quote.is_none() && (r == '"' || r == '\'') {
            quote = Some(r);
            inside = true;
        } else if quote.is_none() && (r == ' ' || r == '\n' || r == '\t') {
            if inside {
                out.push(std::mem::take(&mut cur));
                inside = false;
            }
        } else {
            cur.push(r);
            inside = true;
        }
    }
    if inside {
        out.push(cur);
    }
    out
}

/// The images compose inference trusts to be a test dependency rather than
/// part of the application.
const BACKING_IMAGES: [&str; 21] = [
    "postgres",
    "postgis/postgis",
    "mysql",
    "mariadb",
    "redis",
    "valkey/valkey",
    "mongo",
    "rabbitmq",
    "nats",
    "memcached",
    "elasticsearch",
    "docker.elastic.co/elasticsearch/elasticsearch",
    "opensearchproject/opensearch",
    "minio/minio",
    "localstack/localstack",
    "redpandadata/redpanda",
    "bitnami/kafka",
    "apache/kafka",
    "clickhouse/clickhouse-server",
    "cassandra",
    "mcr.microsoft.com/mssql/server",
];

struct ComposeService {
    image: String,
    has_build: bool,
    environment: Option<Value>,
    tmpfs: Option<Value>,
    healthcheck_test: Option<Value>,
}

/// Decodes a compose file the way Go's typed `yaml.Unmarshal` does, or
/// `None`.
fn parse_compose(b: &[u8]) -> Option<Vec<(String, ComposeService)>> {
    let doc: Value = serde_yaml::from_slice(b).ok()?;
    let root = match doc {
        Value::Null => return Some(Vec::new()),
        Value::Mapping(m) => m,
        _ => return None,
    };
    let mut out = Vec::new();
    for (key, svc) in mapping(&root, "services")?.into_iter().flatten() {
        let key = string_key(key)?;
        let svc = match svc {
            Value::Null => Mapping::new(),
            Value::Mapping(m) => m.clone(),
            _ => return None,
        };
        let healthcheck_test = match mapping(&svc, "healthcheck")? {
            Some(h) => h.get("test").cloned(),
            None => None,
        };
        out.push((
            key,
            ComposeService {
                image: scalar_string(svc.get("image"))?,
                has_build: !matches!(svc.get("build"), None | Some(Value::Null)),
                environment: svc.get("environment").cloned(),
                tmpfs: svc.get("tmpfs").cloned(),
                healthcheck_test,
            },
        ));
    }
    Some(out)
}

fn from_compose(b: &[u8], services: &mut Vec<Service>) {
    let Some(mut file) = parse_compose(b) else {
        return;
    };
    file.sort_by(|a, b| a.0.cmp(&b.0));
    for (key, svc) in file {
        let name = service_name(&key);
        let repo = svc
            .image
            .split_once(':')
            .map_or(svc.image.as_str(), |(r, _)| r);
        let repo = repo.strip_prefix("docker.io/library/").unwrap_or(repo);
        if svc.has_build
            || name.is_empty()
            || services.iter().any(|s| s.name == name)
            || !BACKING_IMAGES.contains(&repo)
            || svc.image.contains("${")
        {
            continue;
        }
        let mut s = Service {
            name,
            image: svc.image.clone(),
            env: compose_env(svc.environment.as_ref()),
            tmpfs: compose_tmpfs(svc.tmpfs.as_ref()),
            ..Service::default()
        };
        match svc.healthcheck_test {
            Some(Value::String(t)) => s.healthcheck = vec!["CMD-SHELL".into(), t],
            Some(Value::Sequence(list)) => {
                s.healthcheck = list.iter().map(sprint_any).collect();
            }
            _ => {}
        }
        services.push(s);
    }
}

/// `fmt.Sprint` of any decoded value; collections print as Go would only
/// approximately, which no healthcheck relies on.
fn sprint_any(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".into(),
        Value::Number(n) => n.to_string(),
        other => sprint(other),
    }
}

/// Reads `environment` in its map or `KEY=value` list form, keeping literal
/// values only (no `${VAR}` interpolation).
fn compose_env(n: Option<&Value>) -> BTreeMap<String, String> {
    match n {
        Some(Value::Mapping(m)) => string_map(Some(m)),
        Some(Value::Sequence(list)) => {
            let mut out = BTreeMap::new();
            for kv in list {
                let Some(kv) = scalar_string(Some(kv)) else {
                    continue;
                };
                if let Some((k, v)) = kv.split_once('=')
                    && !v.contains("${")
                {
                    out.insert(k.to_string(), v.to_string());
                }
            }
            out
        }
        _ => BTreeMap::new(),
    }
}

/// Reads `tmpfs` in its scalar or list form.
fn compose_tmpfs(n: Option<&Value>) -> Vec<String> {
    match n {
        Some(Value::Sequence(list)) => {
            let mut raw = Vec::new();
            for v in list {
                match scalar_string(Some(v)) {
                    Some(s) => raw.push(s),
                    None => return Vec::new(), // Go's Decode fails
                }
            }
            clean_tmpfs_dirs(&raw)
        }
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Bool(_))) => {
            clean_tmpfs_dirs(&[scalar_string(Some(v)).unwrap_or_default()])
        }
        _ => Vec::new(),
    }
}
